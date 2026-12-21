// SPDX-License-Identifier: MIT
//! The single-call Bitcoin market pulse: the port of the Python
//! service's `overview.bitcoin_pulse` with the risk bands ported from
//! TradingMCP's `bitcoin_market_service`.
//!
//! The pulse wraps the Binance BTC quote with the CoinGecko global
//! summary (dominance and total market capitalization) and classifies
//! the combination: HIGH_RISK, OPPORTUNITY_WITH_CAUTION, ALT_RISK,
//! ALT_FAVORABLE, NEUTRAL, and UNKNOWN while a metric is missing.
//! Upstream failures are recorded and answered as partial results — the
//! pulse is context enrichment and never raises for a venue problem.

use super::models::{BitcoinPulse, PulseAssessment, PulseDominance, PulseQuote, PulseTotalMarket};
use super::num::format_optional;
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument};
use joseph_market_core::{Clock, MarketError, snapshot::SnapshotPort};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

/// Instrument the Bitcoin pulse quotes for price, change and volume.
pub const BTC_INSTRUMENT: &str = "binance:perp:BTCUSDT";
/// Absolute 24h BTC move above which the market is directional.
const VOLATILE_PCT: Decimal = Decimal::from_parts(5, 0, 0, false, 0);
/// BTC market-cap share above which alts likely bleed.
const DOMINANCE_HIGH_PCT: Decimal = Decimal::from_parts(55, 0, 0, false, 0);
/// BTC market-cap share below which the market favors alts.
const DOMINANCE_LOW_PCT: Decimal = Decimal::from_parts(45, 0, 0, false, 0);
/// 24h BTC change below which BTC counts as soft.
const SOFT_PCT: Decimal = Decimal::from_parts(15, 0, 0, true, 1);
/// 24h BTC change above which BTC counts as firm.
const FIRM_PCT: Decimal = Decimal::from_parts(15, 0, 0, false, 1);

/// One CoinGecko global market summary (USD), the Python
/// `coingecko.GlobalMarket` reduced to the pulse's fields.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalMarketSummary {
    /// BTC share of the total market cap, in percent.
    pub btc_dominance: Option<Decimal>,
    /// ETH share of the total market cap, in percent.
    pub eth_dominance: Option<Decimal>,
    /// Total market capitalization, in USD.
    pub total_market_cap_usd: Option<Decimal>,
    /// Market-cap 24h change, in percent.
    pub total_market_cap_change_24h_usd: Option<Decimal>,
    /// 24-hour trading volume, in USD.
    pub total_volume_usd: Option<Decimal>,
    /// Volume 24h change, in percent.
    pub volume_change_24h_usd: Option<Decimal>,
    /// Number of tracked coins.
    pub active_cryptocurrencies: Option<i64>,
    /// CoinGecko update time, UTC epoch milliseconds.
    pub updated_at_ms: Option<u64>,
}

/// The CoinGecko global-summary reader behind the pulse (the Python
/// `GlobalMarketReader` protocol).
pub trait GlobalMarkets: Send + Sync {
    /// Downloads the global market summary.
    fn global_market(&self) -> BoxFuture<'_, Result<GlobalMarketSummary, MarketError>>;
}

/// Maps a feed state to its contract text (the serde rename of
/// `FeedState`, the Python `feed_state.value`).
fn feed_state_text(state: &FeedState) -> String {
    match state {
        FeedState::Live => "LIVE".to_owned(),
        FeedState::Poll => "POLL".to_owned(),
        FeedState::Replay => "REPLAY".to_owned(),
        FeedState::Stale => "STALE".to_owned(),
        FeedState::Demo => "DEMO".to_owned(),
        FeedState::Unavailable => "UNAVAILABLE".to_owned(),
        FeedState::Connecting => "CONNECTING".to_owned(),
        FeedState::Delayed => "DELAYED".to_owned(),
    }
}

/// Formats a percent with one decimal and an explicit sign, the Python
/// f-string `{:+.1f}`.
fn signed_pct(value: Decimal) -> String {
    format!("{:+.1}", value.to_f64().unwrap_or_default())
}

/// Formats a percent with one decimal, the Python f-string `{:.1f}`.
fn plain_pct(value: Decimal) -> String {
    format!("{:.1}", value.to_f64().unwrap_or_default())
}

/// Maps the BTC trend, dominance and breadth to a risk band (the Python
/// `classify_risk`): a BTC move over 5 percent in 24 hours is
/// directional rather than noise; dominance above 55 percent means BTC
/// is taking oxygen from alts, below 45 percent is the alt-favorable
/// late-bull setup.
///
/// Returns the risk label and a one-paragraph summary a caller can
/// quote.
pub fn classify_risk(
    btc_change_24h: Decimal,
    btc_dominance: Decimal,
    total_mcap_change_24h: Decimal,
) -> (String, String) {
    let volatile = btc_change_24h.abs() > VOLATILE_PCT;
    let dom_high = btc_dominance > DOMINANCE_HIGH_PCT;
    let dom_low = btc_dominance < DOMINANCE_LOW_PCT;
    if volatile && btc_change_24h < Decimal::ZERO {
        return (
            "HIGH_RISK".to_owned(),
            format!(
                "BTC is down {}% in 24h - that's a meaningful move, not \
noise. Dominance at {}% means alts are likely bleeding harder than the \
headline. Total crypto market cap is {}% on the day. Tight stops or \
sit-out on alt entries until BTC stabilizes.",
                plain_pct(btc_change_24h.abs()),
                plain_pct(btc_dominance),
                signed_pct(total_mcap_change_24h),
            ),
        );
    }
    if volatile && btc_change_24h > Decimal::ZERO {
        let rotation = if dom_high {
            "BTC is leading, alts may lag this leg."
        } else if dom_low {
            "alts probably ripping harder - late-bull behavior."
        } else {
            "balanced rotation, both moving together."
        };
        return (
            "OPPORTUNITY_WITH_CAUTION".to_owned(),
            format!(
                "BTC is up {}% in 24h - a strong move. Dominance at {}%: \
{rotation} Total market cap {}%.",
                plain_pct(btc_change_24h),
                plain_pct(btc_dominance),
                signed_pct(total_mcap_change_24h),
            ),
        );
    }
    if dom_high && btc_change_24h < SOFT_PCT {
        return (
            "ALT_RISK".to_owned(),
            format!(
                "BTC dominance high ({}%) AND BTC soft ({}/24h) - the \
worst combo for altcoins. Capital is in BTC and BTC is not holding; \
alt longs face a double headwind regardless of setups.",
                plain_pct(btc_dominance),
                signed_pct(btc_change_24h),
            ),
        );
    }
    if dom_low && btc_change_24h > FIRM_PCT {
        return (
            "ALT_FAVORABLE".to_owned(),
            format!(
                "BTC dominance low ({}%) and BTC up {}% - a classic \
capital-rotation-into-alts pattern. Macro is permissive for strong \
alt setups.",
                plain_pct(btc_dominance),
                signed_pct(btc_change_24h),
            ),
        );
    }
    (
        "NEUTRAL".to_owned(),
        format!(
            "BTC {}/24h, dominance {}%, total market cap {}%. No strong \
directional signal - individual chart setups carry most of the weight \
here.",
            signed_pct(btc_change_24h),
            plain_pct(btc_dominance),
            signed_pct(total_mcap_change_24h),
        ),
    )
}

/// Classifies the pulse or reports the missing metrics (the Python
/// `_assess`): `UNKNOWN` while any metric is missing.
fn assess(
    btc_change_24h: Option<Decimal>,
    btc_dominance: Option<Decimal>,
    total_mcap_change_24h: Option<Decimal>,
) -> PulseAssessment {
    match (btc_change_24h, btc_dominance, total_mcap_change_24h) {
        (Some(change), Some(dominance), Some(market_cap)) => {
            let (label, summary) = classify_risk(change, dominance, market_cap);
            PulseAssessment { label, summary }
        }
        _ => PulseAssessment {
            label: "UNKNOWN".to_owned(),
            summary: "Some metrics missing; cannot classify.".to_owned(),
        },
    }
}

/// Reads the BTC quote and the CoinGecko global summary (the Python
/// `OverviewService.bitcoin_pulse`).
///
/// Upstream failures are recorded in `errors` and answered as partial
/// results: the pulse is context enrichment and never raises for a
/// venue problem (the ported TradingMCP contract).
pub async fn build(
    snapshots: &dyn SnapshotPort,
    clock: &dyn Clock,
    stale_after_ms: u64,
    coins: Option<&dyn GlobalMarkets>,
) -> BitcoinPulse {
    let now = clock.now_ms();
    let mut problems: Vec<String> = Vec::new();
    let mut quote: Option<PulseQuote> = None;
    let mut btc_change: Option<Decimal> = None;
    let instrument = BTC_INSTRUMENT
        .parse::<Instrument>()
        .expect("the canonical Bitcoin instrument");
    match snapshots.snapshot(&instrument).await {
        Ok(snapshot) => {
            btc_change = snapshot.change_24h_pct;
            let age = now.saturating_sub(snapshot.as_of_ms);
            quote = Some(PulseQuote {
                instrument_id: snapshot.instrument.to_string(),
                price: format_optional(snapshot.last),
                change_24h_pct: format_optional(snapshot.change_24h_pct),
                volume_24h_usd: format_optional(snapshot.turnover_24h_quote),
                feed_state: feed_state_text(&snapshot.feed_state),
                source: snapshot.source.clone(),
                as_of_ms: snapshot.as_of_ms,
                stale: age > stale_after_ms,
            });
        }
        Err(err) => problems.push(format!("bitcoin quote: {err}")),
    }
    let summary = match coins {
        None => {
            problems.push("CoinGecko global source is disabled".to_owned());
            None
        }
        Some(coins) => match coins.global_market().await {
            Ok(summary) => Some(summary),
            Err(err) => {
                problems.push(format!("CoinGecko global: {err}"));
                None
            }
        },
    };
    let (dominance, total_market) = match summary.as_ref() {
        Some(summary) => (
            Some(PulseDominance {
                btc_pct: format_optional(summary.btc_dominance),
                eth_pct: format_optional(summary.eth_dominance),
            }),
            Some(PulseTotalMarket {
                market_cap_usd: format_optional(summary.total_market_cap_usd),
                change_24h_pct: format_optional(summary.total_market_cap_change_24h_usd),
                volume_24h_usd: format_optional(summary.total_volume_usd),
                volume_change_24h_pct: format_optional(summary.volume_change_24h_usd),
                active_cryptocurrencies: summary.active_cryptocurrencies,
                updated_at_ms: summary.updated_at_ms,
            }),
        ),
        None => (None, None),
    };
    let btc_dominance = summary.as_ref().and_then(|s| s.btc_dominance);
    let mcap_change = summary
        .as_ref()
        .and_then(|s| s.total_market_cap_change_24h_usd);
    BitcoinPulse {
        as_of_ms: now,
        bitcoin: quote,
        dominance,
        total_market,
        assessment: assess(btc_change, btc_dominance, mcap_change),
        errors: problems,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps every TradingMCP band label and its reasoning.
    #[test]
    fn classify_risk_bands_match_tradingmcp() {
        use std::str::FromStr;
        let d = |text: &str| Decimal::from_str(text).unwrap();
        let (label, text) = classify_risk(d("-6.2"), d("53.4"), d("-2.7"));
        assert_eq!(label, "HIGH_RISK");
        assert!(text.contains("down 6.2%"));
        let (label, text) = classify_risk(d("6.2"), d("58.0"), d("1.0"));
        assert_eq!(label, "OPPORTUNITY_WITH_CAUTION");
        assert!(text.contains("BTC is leading"));
        let (_, text) = classify_risk(d("6.2"), d("42.0"), d("1.0"));
        assert!(text.contains("late-bull"));
        let (_, text) = classify_risk(d("6.2"), d("50.0"), d("1.0"));
        assert!(text.contains("balanced rotation"));
        let (label, text) = classify_risk(d("-2.0"), d("58.0"), d("-1.0"));
        assert_eq!(label, "ALT_RISK");
        assert!(text.contains("worst combo"));
        let (label, text) = classify_risk(d("2.0"), d("42.0"), d("1.0"));
        assert_eq!(label, "ALT_FAVORABLE");
        assert!(text.contains("capital-rotation"));
        let (label, text) = classify_risk(d("-1.0"), d("50.0"), d("0.5"));
        assert_eq!(label, "NEUTRAL");
        assert!(text.contains("No strong directional signal"));
    }

    /// Keeps the TradingMCP comparison operators exact.
    #[test]
    fn classify_risk_boundaries_stay_strict() {
        use std::str::FromStr;
        let d = |text: &str| Decimal::from_str(text).unwrap();
        assert_eq!(classify_risk(d("-5.0"), d("50.0"), d("0.0")).0, "NEUTRAL");
        assert_eq!(
            classify_risk(d("6.2"), d("55.0"), d("0.0")).0,
            "OPPORTUNITY_WITH_CAUTION"
        );
        assert_eq!(classify_risk(d("-1.5"), d("58.0"), d("0.0")).0, "NEUTRAL");
        assert_eq!(classify_risk(d("1.5"), d("42.0"), d("0.0")).0, "NEUTRAL");
        assert_eq!(classify_risk(d("-6.0"), d("42.0"), d("0.0")).0, "HIGH_RISK");
    }

    /// Reports UNKNOWN while a metric is missing.
    #[test]
    fn assess_without_metrics_is_unknown() {
        let assessment = assess(None, None, None);
        assert_eq!(assessment.label, "UNKNOWN");
        assert_eq!(assessment.summary, "Some metrics missing; cannot classify.");
    }
}
