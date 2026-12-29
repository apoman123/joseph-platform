// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The `request.financial` id registry: every financial id Joseph knows,
//! the periods it accepts, and where its values come from.
//!
//! This is the single source of truth for compile-time validation. An id
//! absent here is a compile diagnostic, never a silent `na` series; an id
//! present here but not yet served by a feed reads `na` at run time (the
//! host has no series for it). The Yahoo field names map the registry onto
//! `quoteSummary` statement-history modules in `joseph-market-feeds`; the
//! two stay in step by the integration tests there.
//!
//! Point-in-time rule (ADR 0014): a period's value becomes visible at its
//! publication time (`maxAge` from Yahoo), never at its period end. When
//! publication data is unavailable the feeds fall back to period end plus
//! ninety days, a conservative delay, and say so in the ADR. A bar sees
//! only periods whose effective time is at or before the bar's time.

/// A `request.financial` period.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FinancialPeriod {
    /// Financial year (`FY`).
    Fy,
    /// Quarter (`FQ`).
    Fq,
    /// Semiannual (`FH`): accepted by TradingView for some ids; Joseph's
    /// Phase 1 feeds do not serve it, so no Phase 1 id lists it.
    Fh,
    /// Trailing twelve months (`TTM`).
    Ttm,
}

impl FinancialPeriod {
    /// Parses a Pine period literal.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text.trim() {
            "FY" => Self::Fy,
            "FQ" => Self::Fq,
            "FH" => Self::Fh,
            "TTM" => Self::Ttm,
            _ => return None,
        })
    }

    /// Returns the Pine period literal.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fy => "FY",
            Self::Fq => "FQ",
            Self::Fh => "FH",
            Self::Ttm => "TTM",
        }
    }
}

/// Which statement a raw id is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatementKind {
    /// `incomeStatementHistory`.
    Income,
    /// `balanceSheetHistory`.
    Balance,
    /// `cashflowStatementHistory`.
    CashFlow,
}

/// Where a registry id's values come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinancialSource {
    /// A statement-history field: the Yahoo field name.
    Statement(StatementKind, &'static str),
    /// Computed from raw fields of the same period (margins, free cash
    /// flow, per-share cash flows). See [`derived_value`].
    Derived(&'static str),
    /// A snapshot board figure, not period history: Phase 1 does not
    /// serve it as a series, so it reads `na` until Phase 2.
    Snapshot(&'static str),
}

/// One registry entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinancialId {
    /// The TradingView id, e.g. `TOTAL_REVENUE`.
    pub id: &'static str,
    /// TradingView group: income statement, balance sheet, cash flow or
    /// per-share / ratio.
    pub group: &'static str,
    /// The periods TradingView lists for this id.
    pub periods: &'static [FinancialPeriod],
    /// Where values come from.
    pub source: FinancialSource,
}

/// All periods Phase 1 serves.
const ALL: &[FinancialPeriod] = &[
    FinancialPeriod::Fq,
    FinancialPeriod::Fy,
    FinancialPeriod::Ttm,
];

/// All ids Joseph knows, frozen for Phase 1 (income statement, balance
/// sheet and cash flow line items plus per-share measures; derived
/// ratios are marked and computed by the feeds where inputs allow).
pub const REGISTRY: &[FinancialId] = &[
    // Income statement.
    inc("TOTAL_REVENUE", "totalRevenue"),
    inc("COST_OF_REVENUE", "costOfRevenue"),
    inc("GROSS_PROFIT", "grossProfit"),
    inc("OPERATING_INCOME", "operatingIncome"),
    inc("NET_INCOME", "netIncome"),
    inc("NET_INCOME_COMMON_STOCKHOLDERS", "netIncome"),
    inc("NET_INCOME_CONTINUING_OPS", "netIncomeFromContinuingOps"),
    inc(
        "INCOME_FROM_CONTINUING_OPERATIONS",
        "netIncomeFromContinuingOps",
    ),
    inc("RESEARCH_DEVELOPMENT", "researchDevelopment"),
    inc("SG_AND_A", "sellingGeneralAdministrative"),
    inc("EBITDA", "ebitda"),
    inc("INTEREST_INCOME", "interestIncome"),
    inc("INTEREST_EXPENSE", "interestExpense"),
    inc("INCOME_BEFORE_TAX", "incomeBeforeTax"),
    inc("INCOME_TAX_EXPENSE", "incomeTaxExpense"),
    inc("OTHER_INCOME_EXPENSE", "otherIncomeExpense"),
    inc("TOTAL_OPERATING_EXPENSES", "totalOperatingExpenses"),
    inc("DEPRECIATION", "depreciation"),
    inc("EFFECT_OF_ACCOUNTING_CHARGES", "effectOfAccountingCharges"),
    inc("EXTRAORDINARY_ITEMS", "extraordinaryItems"),
    inc("NON_RECURRING", "nonRecurring"),
    inc("MINORITY_INTEREST", "minorityInterest"),
    inc("DIVIDENDS", "dividendsPaid"),
    // Balance sheet.
    bal("TOTAL_ASSETS", "totalAssets"),
    bal("TOTAL_LIABILITIES", "totalLiab"),
    bal("TOTAL_EQUITY", "totalStockholderEquity"),
    bal("CASH_AND_EQUIVALENTS", "cash"),
    bal("TOTAL_CASH", "totalCash"),
    bal("SHORT_TERM_INVESTMENTS", "shortTermInvestments"),
    bal("NET_DEBT", "netDebt"),
    bal("TOTAL_DEBT", "totalDebt"),
    bal("LONG_TERM_DEBT", "longTermDebt"),
    bal("SHORT_TERM_DEBT", "shortTermDebt"),
    bal("ACCOUNTS_RECEIVABLE", "accountsReceivable"),
    bal("INVENTORIES", "inventory"),
    bal("TOTAL_CURRENT_ASSETS", "totalCurrentAssets"),
    bal("TOTAL_CURRENT_LIABILITIES", "totalCurrentLiabilities"),
    bal("BOOK_VALUE", "bookValue"),
    bal("TOTAL_SHARES_OUTSTANDING", "ordinarySharesNumber"),
    bal("COMMON_STOCK_EQUITY", "commonStockEquity"),
    bal("RETAINED_EARNINGS", "retainedEarnings"),
    bal("GOODWILL", "goodwill"),
    bal("TANGIBLE_BOOK_VALUE", "tangibleBookValue"),
    bal("WORKING_CAPITAL", "workingCapital"),
    // Cash flow.
    cf(
        "CASH_F_OPERATING_ACTIVITIES",
        "totalCashFromOperatingActivities",
    ),
    cf(
        "CASH_F_INVESTING_ACTIVITIES",
        "totalCashflowsFromInvestingActivities",
    ),
    cf(
        "CASH_F_FINANCING_ACTIVITIES",
        "totalCashFromFinancingActivities",
    ),
    cf("CAPEX", "capitalExpenditures"),
    cf("CHANGE_IN_CASH", "changeInCash"),
    cf("DEPRECIATION_AND_AMORTIZATION", "depreciation"),
    cf("DIVIDENDS_PAID", "dividendsPaid"),
    cf("STOCK_ISSUED", "stockIssued"),
    cf("NET_CHANGE_IN_CASH", "changeInCash"),
    cf("CASH_F_DIVIDENDS_PAID", "dividendsPaid"),
    // Per-share measures. Yahoo reports these only inside statements
    // through derived inputs; the feeds compute them from the raw
    // fields below.
    FinancialId {
        id: "EARNINGS_PER_SHARE_DILUTED",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("eps_diluted"),
    },
    FinancialId {
        id: "EARNINGS_PER_SHARE_BASIC",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("eps_basic"),
    },
    FinancialId {
        id: "BOOK_VALUE_PER_SHARE",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("book_value_per_share"),
    },
    FinancialId {
        id: "DIVIDENDS_PER_SHARE",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("dividends_per_share"),
    },
    FinancialId {
        id: "SALES_PER_SHARE",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("sales_per_share"),
    },
    FinancialId {
        id: "CASH_PER_SHARE",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("cash_per_share"),
    },
    FinancialId {
        id: "FREE_CASH_FLOW_PER_SHARE",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("free_cash_flow_per_share"),
    },
    FinancialId {
        id: "OPERATING_CASH_FLOW_PER_SHARE",
        group: "per-share",
        periods: ALL,
        source: FinancialSource::Derived("operating_cash_flow_per_share"),
    },
    // Derived ratios (Phase 1: computed by the feeds from raw inputs;
    // snapshot ratios are Phase 2 and read na for now).
    FinancialId {
        id: "GROSS_MARGIN",
        group: "ratio",
        periods: ALL,
        source: FinancialSource::Derived("gross_margin"),
    },
    FinancialId {
        id: "OPERATING_MARGIN",
        group: "ratio",
        periods: ALL,
        source: FinancialSource::Derived("operating_margin"),
    },
    FinancialId {
        id: "PROFIT_MARGIN",
        group: "ratio",
        periods: ALL,
        source: FinancialSource::Derived("profit_margin"),
    },
    FinancialId {
        id: "EBITDA_MARGIN",
        group: "ratio",
        periods: ALL,
        source: FinancialSource::Derived("ebitda_margin"),
    },
    FinancialId {
        id: "FREE_CASH_FLOW",
        group: "cash-flow",
        periods: ALL,
        source: FinancialSource::Derived("free_cash_flow"),
    },
    FinancialId {
        id: "ENTERPRISE_VALUE_EBITDA",
        group: "ratio",
        periods: ALL,
        source: FinancialSource::Snapshot("enterpriseToEbitda"),
    },
];

/// Builds an income-statement entry.
const fn inc(id: &'static str, field: &'static str) -> FinancialId {
    FinancialId {
        id,
        group: "income-statement",
        periods: ALL,
        source: FinancialSource::Statement(StatementKind::Income, field),
    }
}

/// Builds a balance-sheet entry.
const fn bal(id: &'static str, field: &'static str) -> FinancialId {
    FinancialId {
        id,
        group: "balance-sheet",
        periods: ALL,
        source: FinancialSource::Statement(StatementKind::Balance, field),
    }
}

/// Builds a cash-flow entry.
const fn cf(id: &'static str, field: &'static str) -> FinancialId {
    FinancialId {
        id,
        group: "cash-flow",
        periods: ALL,
        source: FinancialSource::Statement(StatementKind::CashFlow, field),
    }
}

/// Returns the registry entry for `id`, or None when unknown.
pub fn lookup(id: &str) -> Option<&'static FinancialId> {
    REGISTRY.iter().find(|entry| entry.id == id)
}

/// Validates `financial_id` and `period` against the registry.
///
/// # Errors
///
/// Returns the diagnostic message when the id is unknown, the period is
/// not a Pine period, or the id does not accept the period.
pub fn validate(financial_id: &str, period: &str) -> Result<FinancialId, String> {
    let Some(entry) = lookup(financial_id) else {
        return Err(format!(
            "request.financial() has no financial id \"{financial_id}\""
        ));
    };
    let Some(parsed) = FinancialPeriod::parse(period) else {
        return Err(format!(
            "request.financial() period \"{period}\" is not FY, FQ, FH or TTM"
        ));
    };
    if !entry.periods.contains(&parsed) {
        return Err(format!(
            "request.financial() id \"{financial_id}\" does not accept period \"{period}\""
        ));
    }
    Ok(*entry)
}

/// Returns whether the entry's source is a period-history statement or a
/// derived computation over one (as opposed to a snapshot board figure).
pub fn is_period_history(entry: FinancialId) -> bool {
    !matches!(entry.source, FinancialSource::Snapshot(_))
}

/// Computes a derived id's value from one period's raw fields, or None
/// when an input is missing or the divisor is zero. `get` maps a Yahoo
/// field name to its value in the period.
pub fn derived_value(name: &str, get: impl Fn(&str) -> Option<f64>) -> Option<f64> {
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
            Some(op + capex) // Yahoo reports capex negative.
        }
        "eps_diluted" => ratio("netIncome", "ordinarySharesNumber"),
        "eps_basic" => ratio("netIncome", "ordinarySharesNumber"),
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

/// Returns the value visible at `bar_ms` from `points` sorted by
/// effective time: the last point whose effective time is at or before
/// the bar, or None (Pine `na`) before the first one. This is the
/// point-in-time stepping rule: a later period never leaks onto an
/// earlier bar.
pub fn value_at(points: &[(i64, f64)], bar_ms: i64) -> Option<f64> {
    let idx = points.partition_point(|(effective, _)| *effective <= bar_ms);
    idx.checked_sub(1).map(|idx| points[idx].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registry is well formed: unique ids, non-empty period lists.
    #[test]
    fn registry_is_well_formed() {
        assert!(REGISTRY.len() >= 60, "Phase 1 target is >=60 ids");
        let mut ids: Vec<&str> = REGISTRY.iter().map(|e| e.id).collect();
        let unique = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), unique, "duplicate financial ids");
        assert!(REGISTRY.iter().all(|e| !e.periods.is_empty()));
        assert!(REGISTRY.iter().all(|e| !e.id.is_empty()));
    }

    /// Validation accepts known id/period pairs and rejects the rest.
    #[test]
    fn validation_rejects_unknown_ids_and_bad_periods() {
        assert!(validate("TOTAL_REVENUE", "FQ").is_ok());
        assert!(validate("TOTAL_REVENUE", "FY").is_ok());
        assert!(validate("TOTAL_REVENUE", "TTM").is_ok());
        assert!(validate("TOTAL_REVENUE", "FH").is_err());
        assert!(validate("TOTAL_REVENUE", "Q1").is_err());
        assert!(validate("NO_SUCH_ID", "FQ").is_err());
        assert!(validate("EARNINGS_PER_SHARE_DILUTED", "FQ").is_ok());
        assert_eq!(FinancialPeriod::parse("FQ").unwrap().as_str(), "FQ");
    }

    /// Derived ratios compute from raw inputs and stay None on gaps.
    #[test]
    fn derived_values_need_their_inputs() {
        let fields: &[(&str, f64)] = &[
            ("grossProfit", 30.0),
            ("totalRevenue", 100.0),
            ("totalCashFromOperatingActivities", 50.0),
            ("capitalExpenditures", -10.0),
            ("netIncome", 20.0),
            ("ordinarySharesNumber", 10.0),
        ];
        let get = |name: &str| fields.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
        assert_eq!(derived_value("gross_margin", &get), Some(0.3));
        assert_eq!(derived_value("free_cash_flow", &get), Some(40.0));
        assert_eq!(derived_value("eps_diluted", &get), Some(2.0));
        assert_eq!(derived_value("nope", &get), None);
        let empty = |_: &str| None;
        assert_eq!(derived_value("gross_margin", &empty), None);
        assert_eq!(derived_value("eps_diluted", &empty), None);
    }

    /// Point-in-time stepping: na before the first period, last value
    /// held across gaps, and no look-ahead onto earlier bars.
    #[test]
    fn value_at_steps_on_publication_and_never_leaks_forward() {
        let points = [(1_000, 10.0), (2_000, 20.0), (4_000, 30.0)];
        assert_eq!(value_at(&points, 999), None);
        assert_eq!(value_at(&points, 1_000), Some(10.0));
        assert_eq!(value_at(&points, 1_999), Some(10.0));
        assert_eq!(value_at(&points, 3_999), Some(20.0));
        assert_eq!(value_at(&points, 4_000), Some(30.0));
        assert_eq!(value_at(&[], 5_000), None);
    }
}
