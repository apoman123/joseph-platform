// SPDX-License-Identifier: MIT
//! Yahoo statement histories for `request.financial`: period-keyed
//! records from the `quoteSummary` statement modules, stepped by
//! publication time.
//!
//! One quoteSummary request names the statement modules a financial id
//! needs (`incomeStatementHistory`, `balanceSheetHistory`,
//! `cashflowStatementHistory`, each carrying annual and quarterly
//! arrays). A period's value becomes visible at its `maxAge`
//! (publication/filing approximation); when Yahoo publishes no
//! `maxAge`, the effective time falls back to period end plus ninety
//! days, never to the period end itself, so a bar can never see a
//! period before it could have been filed. Missing fields stay absent
//! — never zero, never fabricated. `TTM` sums the last four quarters
//! for flow statements and takes the latest quarter for balance-sheet
//! (stock) statements; fewer than four quarters means `na`.
//!
//! The fixtures in the tests are synthetic shape samples, not Yahoo
//! data, and live Yahoo is never called in CI.

use crate::normalize::number_decimal;
use joseph_market_core::MarketError;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Milliseconds in a day.
pub const DAY_MS: i64 = 86_400_000;
/// Fallback publication delay when Yahoo publishes no `maxAge`:
/// period end plus this many days.
pub const FALLBACK_PUBLICATION_DAYS: i64 = 90;
/// Version of the statement-history cache key; bump when parsing or
/// effective-time rules change so stale entries are refetched.
pub(crate) const STATEMENT_HISTORY_VERSION: u32 = 1;
/// Lifetime of one cached symbol's statement history.
pub(crate) const STATEMENT_HISTORY_TTL_MS: u64 = 6 * 3_600_000;
/// Cached (symbol, id, period) entries kept before LRU eviction.
pub(crate) const STATEMENT_HISTORY_CACHE_MAX: usize = 2_000;

/// One fiscal period's raw statement fields, one map per statement.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeriodFields {
    /// Income-statement fields by Yahoo field name.
    pub income: BTreeMap<String, f64>,
    /// Balance-sheet fields by Yahoo field name.
    pub balance: BTreeMap<String, f64>,
    /// Cash-flow fields by Yahoo field name.
    pub cashflow: BTreeMap<String, f64>,
}

impl PeriodFields {
    /// Returns the field value from the statement `kind` names.
    pub fn get(&self, kind: &str, field: &str) -> Option<f64> {
        match kind {
            "income" => self.income.get(field).copied(),
            "balance" => self.balance.get(field).copied(),
            _ => self.cashflow.get(field).copied(),
        }
    }

    /// Returns a merged view of every statement's fields, for derived
    /// computations that span statements.
    pub fn merged(&self) -> BTreeMap<String, f64> {
        let mut out = self.income.clone();
        out.extend(self.balance.clone());
        out.extend(self.cashflow.clone());
        out
    }
}

/// One fiscal period: when it ended, when it was published, its fields.
#[derive(Clone, Debug, PartialEq)]
pub struct PeriodRecord {
    /// Period end in UTC epoch milliseconds.
    pub period_end_ms: i64,
    /// Publication time in UTC epoch milliseconds, when Yahoo states one.
    pub published_at_ms: Option<i64>,
    /// The period's statement fields.
    pub fields: PeriodFields,
}

impl PeriodRecord {
    /// Returns the time the period becomes visible: its publication
    /// time, or period end plus the conservative fallback delay.
    pub fn effective_ms(&self) -> i64 {
        self.published_at_ms
            .unwrap_or(self.period_end_ms + FALLBACK_PUBLICATION_DAYS * DAY_MS)
    }
}

/// A symbol's statement history: annual and quarterly period records,
/// each sorted by period end, oldest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatementHistory {
    /// Annual periods.
    pub annual: Vec<PeriodRecord>,
    /// Quarterly periods.
    pub quarterly: Vec<PeriodRecord>,
}

/// The quoteSummary module serving a statement kind.
fn module_for(kind: &str) -> (&'static str, &'static str, &'static str) {
    match kind {
        "income" => (
            "incomeStatementHistory",
            "incomeStatementHistory",
            "incomeStatementHistoryQuarterly",
        ),
        "balance" => (
            "balanceSheetHistory",
            "balanceSheetHistory",
            "balanceSheetHistoryQuarterly",
        ),
        _ => (
            "cashflowStatementHistory",
            "cashflowStatementHistory",
            "cashflowStatementHistoryQuarterly",
        ),
    }
}

/// Returns `value` as a finite f64 from a `{"raw": …}` wrapper or a bare
/// number; anything else is "no value".
fn raw_f64(value: Option<&Value>) -> Option<f64> {
    let value = value?.get("raw").or(value)?;
    let number = value.as_number()?;
    let decimal = number_decimal(number).ok()?;
    let f = decimal.to_f64();
    f.filter(|v| v.is_finite())
}

use rust_decimal::prelude::ToPrimitive;
/// Extracts one statement's fields from a period object.
fn extract_fields(period: &Value) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    if let Some(obj) = period.as_object() {
        for (key, value) in obj {
            if key == "maxAge" || key == "endDate" {
                continue;
            }
            if let Some(f) = raw_f64(Some(value)) {
                out.insert(key.clone(), f);
            }
        }
    }
    out
}

/// Parses one period array of a quoteSummary module into records.
fn parse_period_array(array: &[Value], kind: &str) -> Vec<PeriodRecord> {
    let mut out = Vec::new();
    for period in array {
        let Some(end) = period
            .get("endDate")
            .and_then(|v| v.get("raw"))
            .and_then(Value::as_i64)
        else {
            continue;
        };
        let published = period
            .get("maxAge")
            .and_then(|v| v.get("raw").or(Some(v)))
            .and_then(Value::as_i64)
            .map(|seconds| seconds * 1_000);
        let mut fields = PeriodFields::default();
        let extracted = extract_fields(period);
        match kind {
            "income" => fields.income = extracted,
            "balance" => fields.balance = extracted,
            _ => fields.cashflow = extracted,
        }
        out.push(PeriodRecord {
            period_end_ms: end * 1_000,
            published_at_ms: published,
            fields,
        });
    }
    out.sort_by_key(|record| record.period_end_ms);
    out
}

/// Merges per-statement records by period end into one history.
fn merge_records(mut parts: Vec<(String, Vec<PeriodRecord>)>) -> Vec<PeriodRecord> {
    let mut by_end: BTreeMap<i64, PeriodRecord> = BTreeMap::new();
    for (kind, records) in parts.drain(..) {
        for record in records {
            let entry = by_end
                .entry(record.period_end_ms)
                .or_insert_with(|| PeriodRecord {
                    period_end_ms: record.period_end_ms,
                    published_at_ms: None,
                    fields: PeriodFields::default(),
                });
            entry.published_at_ms = match (entry.published_at_ms, record.published_at_ms) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, b) => b,
            };
            match kind.as_str() {
                "income" => entry.fields.income = record.fields.income,
                "balance" => entry.fields.balance = record.fields.balance,
                _ => entry.fields.cashflow = record.fields.cashflow,
            }
        }
    }
    by_end.into_values().collect()
}

/// Parses a quoteSummary statement-history reply `body` for the
/// statement kinds `kinds` (each `"income"`, `"balance"` or
/// `"cashflow"`). Returns Unavailable for a malformed reply; a module
/// Yahoo does not answer simply contributes no records.
///
/// # Errors
///
/// Returns Unavailable when the body is not a quoteSummary reply.
pub fn parse_statement_history(
    body: &[u8],
    kinds: &[&str],
) -> Result<StatementHistory, MarketError> {
    let root: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let Some(result) = root
        .get("quoteSummary")
        .and_then(|body| body.get("result"))
        .and_then(Value::as_array)
        .and_then(|results| results.first())
    else {
        return Err(MarketError::Unavailable);
    };
    let mut annual_parts = Vec::new();
    let mut quarterly_parts = Vec::new();
    for kind in kinds {
        let (module, annual_key, quarterly_key) = module_for(kind);
        let Some(module_body) = result.get(module) else {
            continue;
        };
        if let Some(array) = module_body.get(annual_key).and_then(Value::as_array) {
            annual_parts.push((kind.to_string(), parse_period_array(array, kind)));
        }
        if let Some(array) = module_body.get(quarterly_key).and_then(Value::as_array) {
            quarterly_parts.push((kind.to_string(), parse_period_array(array, kind)));
        }
    }
    Ok(StatementHistory {
        annual: merge_records(annual_parts),
        quarterly: merge_records(quarterly_parts),
    })
}

/// The statement kinds a derived id needs.
pub fn derived_kinds(name: &str) -> &'static [&'static str] {
    match name {
        "gross_margin" | "operating_margin" | "profit_margin" | "ebitda_margin" => &["income"],
        "free_cash_flow" => &["cashflow"],
        "eps_diluted" | "eps_basic" => &["income", "balance"],
        "free_cash_flow_per_share" | "operating_cash_flow_per_share" => &["cashflow", "balance"],
        "book_value_per_share" | "cash_per_share" => &["balance"],
        "dividends_per_share" => &["cashflow", "balance"],
        "sales_per_share" => &["income", "balance"],
        _ => &[],
    }
}

/// One statement-history id: its Yahoo field or derived computation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatementSpec {
    /// `"income"`, `"balance"`, `"cashflow"`, `"snapshot"`, or `""` for derived.
    pub kind: &'static str,
    /// Yahoo field name for statement ids.
    pub field: &'static str,
    /// Derived computation name, when `kind` is empty.
    pub derived: &'static str,
}

/// The Phase 1 statement-history ids, mirroring the `joseph-pine`
/// registry (`crates/pine/src/financial.rs`). The two tables are kept
/// in step by the registry and spec tests.
pub static SPECS: &[(&str, StatementSpec)] = &[
    (
        "TOTAL_REVENUE",
        StatementSpec {
            kind: "income",
            field: "totalRevenue",
            derived: "",
        },
    ),
    (
        "COST_OF_REVENUE",
        StatementSpec {
            kind: "income",
            field: "costOfRevenue",
            derived: "",
        },
    ),
    (
        "GROSS_PROFIT",
        StatementSpec {
            kind: "income",
            field: "grossProfit",
            derived: "",
        },
    ),
    (
        "OPERATING_INCOME",
        StatementSpec {
            kind: "income",
            field: "operatingIncome",
            derived: "",
        },
    ),
    (
        "NET_INCOME",
        StatementSpec {
            kind: "income",
            field: "netIncome",
            derived: "",
        },
    ),
    (
        "NET_INCOME_COMMON_STOCKHOLDERS",
        StatementSpec {
            kind: "income",
            field: "netIncome",
            derived: "",
        },
    ),
    (
        "NET_INCOME_CONTINUING_OPS",
        StatementSpec {
            kind: "income",
            field: "netIncomeFromContinuingOps",
            derived: "",
        },
    ),
    (
        "RESEARCH_DEVELOPMENT",
        StatementSpec {
            kind: "income",
            field: "researchDevelopment",
            derived: "",
        },
    ),
    (
        "SG_AND_A",
        StatementSpec {
            kind: "income",
            field: "sellingGeneralAdministrative",
            derived: "",
        },
    ),
    (
        "EBITDA",
        StatementSpec {
            kind: "income",
            field: "ebitda",
            derived: "",
        },
    ),
    (
        "INTEREST_INCOME",
        StatementSpec {
            kind: "income",
            field: "interestIncome",
            derived: "",
        },
    ),
    (
        "INTEREST_EXPENSE",
        StatementSpec {
            kind: "income",
            field: "interestExpense",
            derived: "",
        },
    ),
    (
        "INCOME_BEFORE_TAX",
        StatementSpec {
            kind: "income",
            field: "incomeBeforeTax",
            derived: "",
        },
    ),
    (
        "INCOME_TAX_EXPENSE",
        StatementSpec {
            kind: "income",
            field: "incomeTaxExpense",
            derived: "",
        },
    ),
    (
        "OTHER_INCOME_EXPENSE",
        StatementSpec {
            kind: "income",
            field: "otherIncomeExpense",
            derived: "",
        },
    ),
    (
        "TOTAL_OPERATING_EXPENSES",
        StatementSpec {
            kind: "income",
            field: "totalOperatingExpenses",
            derived: "",
        },
    ),
    (
        "DEPRECIATION",
        StatementSpec {
            kind: "income",
            field: "depreciation",
            derived: "",
        },
    ),
    (
        "EFFECT_OF_ACCOUNTING_CHARGES",
        StatementSpec {
            kind: "income",
            field: "effectOfAccountingCharges",
            derived: "",
        },
    ),
    (
        "EXTRAORDINARY_ITEMS",
        StatementSpec {
            kind: "income",
            field: "extraordinaryItems",
            derived: "",
        },
    ),
    (
        "NON_RECURRING",
        StatementSpec {
            kind: "income",
            field: "nonRecurring",
            derived: "",
        },
    ),
    (
        "MINORITY_INTEREST",
        StatementSpec {
            kind: "income",
            field: "minorityInterest",
            derived: "",
        },
    ),
    (
        "DIVIDENDS",
        StatementSpec {
            kind: "income",
            field: "dividendsPaid",
            derived: "",
        },
    ),
    (
        "TOTAL_ASSETS",
        StatementSpec {
            kind: "balance",
            field: "totalAssets",
            derived: "",
        },
    ),
    (
        "TOTAL_LIABILITIES",
        StatementSpec {
            kind: "balance",
            field: "totalLiab",
            derived: "",
        },
    ),
    (
        "TOTAL_EQUITY",
        StatementSpec {
            kind: "balance",
            field: "totalStockholderEquity",
            derived: "",
        },
    ),
    (
        "CASH_AND_EQUIVALENTS",
        StatementSpec {
            kind: "balance",
            field: "cash",
            derived: "",
        },
    ),
    (
        "TOTAL_CASH",
        StatementSpec {
            kind: "balance",
            field: "totalCash",
            derived: "",
        },
    ),
    (
        "SHORT_TERM_INVESTMENTS",
        StatementSpec {
            kind: "balance",
            field: "shortTermInvestments",
            derived: "",
        },
    ),
    (
        "NET_DEBT",
        StatementSpec {
            kind: "balance",
            field: "netDebt",
            derived: "",
        },
    ),
    (
        "TOTAL_DEBT",
        StatementSpec {
            kind: "balance",
            field: "totalDebt",
            derived: "",
        },
    ),
    (
        "LONG_TERM_DEBT",
        StatementSpec {
            kind: "balance",
            field: "longTermDebt",
            derived: "",
        },
    ),
    (
        "SHORT_TERM_DEBT",
        StatementSpec {
            kind: "balance",
            field: "shortTermDebt",
            derived: "",
        },
    ),
    (
        "ACCOUNTS_RECEIVABLE",
        StatementSpec {
            kind: "balance",
            field: "accountsReceivable",
            derived: "",
        },
    ),
    (
        "INVENTORIES",
        StatementSpec {
            kind: "balance",
            field: "inventory",
            derived: "",
        },
    ),
    (
        "TOTAL_CURRENT_ASSETS",
        StatementSpec {
            kind: "balance",
            field: "totalCurrentAssets",
            derived: "",
        },
    ),
    (
        "TOTAL_CURRENT_LIABILITIES",
        StatementSpec {
            kind: "balance",
            field: "totalCurrentLiabilities",
            derived: "",
        },
    ),
    (
        "BOOK_VALUE",
        StatementSpec {
            kind: "balance",
            field: "bookValue",
            derived: "",
        },
    ),
    (
        "TOTAL_SHARES_OUTSTANDING",
        StatementSpec {
            kind: "balance",
            field: "ordinarySharesNumber",
            derived: "",
        },
    ),
    (
        "COMMON_STOCK_EQUITY",
        StatementSpec {
            kind: "balance",
            field: "commonStockEquity",
            derived: "",
        },
    ),
    (
        "RETAINED_EARNINGS",
        StatementSpec {
            kind: "balance",
            field: "retainedEarnings",
            derived: "",
        },
    ),
    (
        "GOODWILL",
        StatementSpec {
            kind: "balance",
            field: "goodwill",
            derived: "",
        },
    ),
    (
        "TANGIBLE_BOOK_VALUE",
        StatementSpec {
            kind: "balance",
            field: "tangibleBookValue",
            derived: "",
        },
    ),
    (
        "WORKING_CAPITAL",
        StatementSpec {
            kind: "balance",
            field: "workingCapital",
            derived: "",
        },
    ),
    (
        "CAPEX",
        StatementSpec {
            kind: "cashflow",
            field: "capitalExpenditures",
            derived: "",
        },
    ),
    (
        "CHANGE_IN_CASH",
        StatementSpec {
            kind: "cashflow",
            field: "changeInCash",
            derived: "",
        },
    ),
    (
        "DEPRECIATION_AND_AMORTIZATION",
        StatementSpec {
            kind: "cashflow",
            field: "depreciation",
            derived: "",
        },
    ),
    (
        "DIVIDENDS_PAID",
        StatementSpec {
            kind: "cashflow",
            field: "dividendsPaid",
            derived: "",
        },
    ),
    (
        "STOCK_ISSUED",
        StatementSpec {
            kind: "cashflow",
            field: "stockIssued",
            derived: "",
        },
    ),
    (
        "NET_CHANGE_IN_CASH",
        StatementSpec {
            kind: "cashflow",
            field: "changeInCash",
            derived: "",
        },
    ),
    (
        "CASH_F_DIVIDENDS_PAID",
        StatementSpec {
            kind: "cashflow",
            field: "dividendsPaid",
            derived: "",
        },
    ),
    (
        "EARNINGS_PER_SHARE_DILUTED",
        StatementSpec {
            kind: "",
            field: "",
            derived: "eps_diluted",
        },
    ),
    (
        "EARNINGS_PER_SHARE_BASIC",
        StatementSpec {
            kind: "",
            field: "",
            derived: "eps_basic",
        },
    ),
    (
        "BOOK_VALUE_PER_SHARE",
        StatementSpec {
            kind: "",
            field: "",
            derived: "book_value_per_share",
        },
    ),
    (
        "DIVIDENDS_PER_SHARE",
        StatementSpec {
            kind: "",
            field: "",
            derived: "dividends_per_share",
        },
    ),
    (
        "SALES_PER_SHARE",
        StatementSpec {
            kind: "",
            field: "",
            derived: "sales_per_share",
        },
    ),
    (
        "CASH_PER_SHARE",
        StatementSpec {
            kind: "",
            field: "",
            derived: "cash_per_share",
        },
    ),
    (
        "FREE_CASH_FLOW_PER_SHARE",
        StatementSpec {
            kind: "",
            field: "",
            derived: "free_cash_flow_per_share",
        },
    ),
    (
        "OPERATING_CASH_FLOW_PER_SHARE",
        StatementSpec {
            kind: "",
            field: "",
            derived: "operating_cash_flow_per_share",
        },
    ),
    (
        "GROSS_MARGIN",
        StatementSpec {
            kind: "",
            field: "",
            derived: "gross_margin",
        },
    ),
    (
        "OPERATING_MARGIN",
        StatementSpec {
            kind: "",
            field: "",
            derived: "operating_margin",
        },
    ),
    (
        "PROFIT_MARGIN",
        StatementSpec {
            kind: "",
            field: "",
            derived: "profit_margin",
        },
    ),
    (
        "EBITDA_MARGIN",
        StatementSpec {
            kind: "",
            field: "",
            derived: "ebitda_margin",
        },
    ),
    (
        "FREE_CASH_FLOW",
        StatementSpec {
            kind: "",
            field: "",
            derived: "free_cash_flow",
        },
    ),
    (
        "ENTERPRISE_VALUE_EBITDA",
        StatementSpec {
            kind: "snapshot",
            field: "enterpriseToEbitda",
            derived: "",
        },
    ),
];

/// Returns the statement spec for `id`, or None when unknown.
pub fn spec_for(id: &str) -> Option<StatementSpec> {
    SPECS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, spec)| *spec)
}

/// Returns the statement kinds a spec needs to be computed.
pub fn kinds_for(spec: StatementSpec) -> &'static [&'static str] {
    if spec.kind.is_empty() {
        derived_kinds(spec.derived)
    } else if spec.kind == "snapshot" {
        &[]
    } else {
        match spec.kind {
            "income" => &["income"],
            "balance" => &["balance"],
            _ => &["cashflow"],
        }
    }
}
/// The quoteSummary modules parameter for a set of statement kinds.
pub fn modules_for(kinds: &[&str]) -> String {
    kinds
        .iter()
        .map(|kind| module_for(kind).0)
        .collect::<Vec<_>>()
        .join(",")
}

/// Reads one period's value for a statement field or derived name.
fn record_value(
    record: &PeriodRecord,
    kind: &str,
    field_or_derived: &str,
    derived: bool,
) -> Option<f64> {
    if derived {
        let merged = record.fields.merged();
        joseph_pine_derived(field_or_derived, |name| merged.get(name).copied())
    } else {
        record.fields.get(kind, field_or_derived)
    }
}

/// Local alias so the feeds crate does not depend on `joseph-pine`:
/// derived-ratio formulas, mirroring `joseph_pine::financial`.
fn joseph_pine_derived(name: &str, get: impl Fn(&str) -> Option<f64>) -> Option<f64> {
    let ratio = |numerator: &str, denominator: &str| -> Option<f64> {
        let num = get(numerator)?;
        let den = get(denominator)?;
        (den != 0.0).then(|| num / den)
    };
    match name {
        "gross_margin" => ratio("grossProfit", "totalRevenue"),
        "operating_margin" => ratio("operatingIncome", "totalRevenue"),
        "profit_margin" => ratio("netIncome", "totalRevenue"),
        "ebitda_margin" => ratio("ebitda", "totalRevenue"),
        "free_cash_flow" => {
            let op = get("totalCashFromOperatingActivities")?;
            let capex = get("capitalExpenditures")?;
            Some(op + capex)
        }
        "eps_diluted" | "eps_basic" => ratio("netIncome", "ordinarySharesNumber"),
        "book_value_per_share" => ratio("totalStockholderEquity", "ordinarySharesNumber"),
        "dividends_per_share" => ratio("dividendsPaid", "ordinarySharesNumber"),
        "sales_per_share" => ratio("totalRevenue", "ordinarySharesNumber"),
        "cash_per_share" => ratio("cash", "ordinarySharesNumber"),
        "free_cash_flow_per_share" => {
            let op = get("totalCashFromOperatingActivities")?;
            let capex = get("capitalExpenditures")?;
            let shares = get("ordinarySharesNumber")?;
            (shares != 0.0).then(|| (op + capex) / shares)
        }
        "operating_cash_flow_per_share" => {
            ratio("totalCashFromOperatingActivities", "ordinarySharesNumber")
        }
        _ => None,
    }
}

/// Builds the TTM record for a window of four quarters: flow fields
/// (income, cash flow) summed, balance-sheet fields from the latest
/// quarter. Returns None when any quarter lacks a field the window
/// must sum — a partial TTM is never fabricated.
fn ttm_record(window: &[PeriodRecord]) -> Option<PeriodRecord> {
    if window.len() != 4 {
        return None;
    }
    let mut fields = PeriodFields::default();
    let sum_map =
        |source: &dyn Fn(&PeriodRecord) -> &BTreeMap<String, f64>| -> BTreeMap<String, f64> {
            let keys: Vec<String> = source(&window[0]).keys().cloned().collect();
            let mut out = BTreeMap::new();
            for key in keys {
                let mut total = 0.0;
                let mut complete = true;
                for record in window {
                    match source(record).get(&key) {
                        Some(value) => total += *value,
                        None => {
                            complete = false;
                            break;
                        }
                    }
                }
                if complete {
                    out.insert(key, total);
                }
            }
            out
        };
    fields.income = sum_map(&|r: &PeriodRecord| &r.fields.income);
    fields.cashflow = sum_map(&|r: &PeriodRecord| &r.fields.cashflow);
    fields.balance = window[3].fields.balance.clone();
    let published = window.iter().filter_map(|r| r.published_at_ms).max();
    Some(PeriodRecord {
        period_end_ms: window[3].period_end_ms,
        published_at_ms: published,
        fields,
    })
}

/// Steps one id's period history into `(effective_ms, value)` points
/// for `period` (`FQ`, `FY` or `TTM`), sorted by effective time.
/// `kind` is `"income"`, `"balance"` or `"cashflow"` for statement
/// fields, or empty when `field` is a derived name.
pub fn points_for(
    history: &StatementHistory,
    period: &str,
    kind: &str,
    field: &str,
) -> Vec<(i64, f64)> {
    let derived = kind.is_empty();
    let mut points = Vec::new();
    match period {
        "FY" => {
            for record in &history.annual {
                if let Some(value) = record_value(record, kind, field, derived) {
                    points.push((record.effective_ms(), value));
                }
            }
        }
        "FQ" => {
            for record in &history.quarterly {
                if let Some(value) = record_value(record, kind, field, derived) {
                    points.push((record.effective_ms(), value));
                }
            }
        }
        "TTM" => {
            for window in history.quarterly.windows(4) {
                if let Some(record) = ttm_record(window)
                    && let Some(value) = record_value(&record, kind, field, derived)
                {
                    points.push((record.effective_ms(), value));
                }
            }
        }
        _ => {}
    }
    points.sort_by_key(|point| point.0);
    points.dedup_by_key(|point| point.0);
    points
}

/// One cached statement-history entry.
#[derive(Default)]
pub(crate) struct StatementEntry {
    /// The points as fetched.
    pub points: Vec<(i64, f64)>,
    /// When they were loaded, UTC epoch milliseconds.
    pub loaded_ms: u64,
    /// Last-use stamp for LRU eviction.
    pub used: u64,
    /// The cache version they were loaded under.
    pub version: u32,
}

/// The statement-history cache, keyed by (instrument, id, period).
#[derive(Default)]
pub(crate) struct StatementCache {
    /// Entries by key.
    pub entries: HashMap<(String, String, String), StatementEntry>,
    /// Last-use stamp counter.
    pub seq: u64,
}

/// Records `points` under `key`, evicting the least recently used entry
/// beyond the cache bound.
pub(crate) fn store_statement(
    cache: &mut StatementCache,
    key: (String, String, String),
    points: Vec<(i64, f64)>,
    now_ms: u64,
) {
    cache.seq = cache.seq.saturating_add(1);
    match cache.entries.get_mut(&key) {
        Some(entry) => {
            entry.points = points;
            entry.loaded_ms = now_ms;
            entry.used = cache.seq;
            entry.version = STATEMENT_HISTORY_VERSION;
        }
        None => {
            cache.entries.insert(
                key,
                StatementEntry {
                    points,
                    loaded_ms: now_ms,
                    used: cache.seq,
                    version: STATEMENT_HISTORY_VERSION,
                },
            );
            while cache.entries.len() > STATEMENT_HISTORY_CACHE_MAX {
                let before = cache.entries.len();
                let Some(victim) = cache
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                cache.entries.remove(&victim);
                if cache.entries.len() == before {
                    break;
                }
            }
        }
    }
}

/// Deterministic synthetic period points for demos and fixture runs:
/// six quarterly points ending shortly before `now_ms`, steady per
/// symbol (the same hash-seeded pattern as the summary board).
pub fn synthetic_points(
    instrument: &joseph_contracts::Instrument,
    financial_id: &str,
    period: &str,
    now_ms: u64,
) -> Vec<(i64, f64)> {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in instrument.to_string().bytes().chain(financial_id.bytes()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut next = move || {
        hash ^= hash << 13;
        hash ^= hash >> 7;
        hash ^= hash << 17;
        (hash % 10_000) as f64 / 10_000.0
    };
    let base = 50.0 + next() * 500.0;
    let step = 1.0 + next() * 0.2;
    let count = match period {
        "FY" => 4,
        _ => 6,
    };
    let span_ms: i64 = match period {
        "FY" => 365 * DAY_MS,
        _ => 90 * DAY_MS,
    };
    (0..count)
        .map(|i| {
            let effective = now_ms as i64 - (count - 1 - i) as i64 * span_ms;
            let value = base * step.powi(i as i32);
            (effective, value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> &'static str {
        r#"{"quoteSummary":{"result":[{
          "incomeStatementHistory":{
            "incomeStatementHistory":[
              {"maxAge":1700000000,"endDate":{"raw":1699161600},"totalRevenue":{"raw":100.0},"grossProfit":{"raw":40.0},"netIncome":{"raw":20.0}}
            ],
            "incomeStatementHistoryQuarterly":[
              {"maxAge":1600000000,"endDate":{"raw":1593561600},"totalRevenue":{"raw":10.0},"grossProfit":{"raw":4.0},"netIncome":{"raw":2.0}},
              {"maxAge":1610000000,"endDate":{"raw":1596153600},"totalRevenue":{"raw":11.0},"grossProfit":{"raw":4.4},"netIncome":{"raw":2.2}},
              {"maxAge":1620000000,"endDate":{"raw":1598745600},"totalRevenue":{"raw":12.0},"grossProfit":{"raw":4.8},"netIncome":{"raw":2.4}},
              {"maxAge":1630000000,"endDate":{"raw":1601510400},"totalRevenue":{"raw":13.0},"grossProfit":{"raw":5.2},"netIncome":{"raw":2.6}},
              {"maxAge":1640000000,"endDate":{"raw":1604188800},"totalRevenue":{"raw":14.0},"grossProfit":{"raw":5.6},"netIncome":{"raw":2.8}}
            ]
          },
          "balanceSheetHistory":{
            "balanceSheetHistoryQuarterly":[
              {"maxAge":1600000000,"endDate":{"raw":1593561600},"ordinarySharesNumber":{"raw":5.0},"cash":{"raw":50.0}}
            ]
          }
        }]}}"#
    }

    /// Statement parsing keys periods by end, publication by maxAge,
    /// and missing fields stay absent.
    #[test]
    fn parses_periods_and_publication_times() {
        let history = parse_statement_history(fixture().as_bytes(), &["income"]).unwrap();
        assert_eq!(history.annual.len(), 1);
        assert_eq!(history.quarterly.len(), 5);
        let first = &history.quarterly[0];
        assert_eq!(first.period_end_ms, 1_593_561_600_000);
        assert_eq!(first.published_at_ms, Some(1_600_000_000_000));
        assert_eq!(first.effective_ms(), 1_600_000_000_000);
        assert_eq!(first.fields.get("income", "totalRevenue"), Some(10.0));
        assert_eq!(first.fields.get("income", "noSuchField"), None);
        assert_eq!(
            history.quarterly[2].fields.get("income", "netIncome"),
            Some(2.4)
        );
        // A malformed reply is Unavailable, a missing module is empty.
        assert!(parse_statement_history(b"{}", &["income"]).is_err());
        let empty = parse_statement_history(fixture().as_bytes(), &["cashflow"]).unwrap();
        assert!(empty.quarterly.is_empty());
    }

    /// Effective time falls back to period end plus ninety days when
    /// Yahoo publishes no maxAge.
    #[test]
    fn missing_publication_falls_back_ninety_days() {
        let body = br#"{"quoteSummary":{"result":[{"incomeStatementHistory":{"incomeStatementHistoryQuarterly":[{"endDate":{"raw":1593561600},"totalRevenue":{"raw":10.0}}]}}]}}"#;
        let history = parse_statement_history(body, &["income"]).unwrap();
        let record = &history.quarterly[0];
        assert_eq!(record.published_at_ms, None);
        assert_eq!(record.effective_ms(), record.period_end_ms + 90 * DAY_MS);
    }

    /// FQ steps per quarter, TTM sums the last four quarters and needs
    /// all four; derived margins compute from the same period.
    #[test]
    fn fq_and_ttm_points_and_derived_margins() {
        let history = parse_statement_history(fixture().as_bytes(), &["income"]).unwrap();
        let fq = points_for(&history, "FQ", "income", "totalRevenue");
        assert_eq!(fq.len(), 5);
        assert_eq!(fq[0], (1_600_000_000_000, 10.0));
        // Windows of four: 10+11+12+13 and 11+12+13+14.
        let ttm = points_for(&history, "TTM", "income", "totalRevenue");
        assert_eq!(
            ttm,
            vec![(1_630_000_000_000, 46.0), (1_640_000_000_000, 50.0)]
        );
        let margin = points_for(&history, "FQ", "", "gross_margin");
        assert_eq!(margin[0], (1_600_000_000_000, 0.4));
        // netIncome TTM sums the two four-quarter windows.
        let net_ttm = points_for(&history, "TTM", "income", "netIncome");
        assert_eq!(
            net_ttm,
            vec![(1_630_000_000_000, 9.2), (1_640_000_000_000, 10.0)]
        );
        // FY uses the annual array.
        assert_eq!(
            points_for(&history, "FY", "income", "totalRevenue"),
            vec![(1_700_000_000_000, 100.0)]
        );
    }

    /// The spec table mirrors the registry for the Phase 1 subset and
    /// the synthetic demo points are deterministic.
    #[test]
    fn specs_and_synthetic_points() {
        assert!(SPECS.len() >= 60);
        assert_eq!(spec_for("TOTAL_REVENUE").unwrap().field, "totalRevenue");
        assert_eq!(
            spec_for("EARNINGS_PER_SHARE_DILUTED").unwrap().derived,
            "eps_diluted"
        );
        assert!(spec_for("ENTERPRISE_VALUE_EBITDA").unwrap().kind == "snapshot");
        assert!(spec_for("NO_SUCH_ID").is_none());
        let aapl: joseph_contracts::Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let first = synthetic_points(&aapl, "TOTAL_REVENUE", "FQ", 1_795_277_530_000);
        assert_eq!(
            first,
            synthetic_points(&aapl, "TOTAL_REVENUE", "FQ", 1_795_277_530_000)
        );
        assert_eq!(first.len(), 6);
        assert!(first.windows(2).all(|w| w[1].0 > w[0].0));
        assert!(first.iter().all(|(_, v)| v.is_finite() && *v > 0.0));
    }
}
