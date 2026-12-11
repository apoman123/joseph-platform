// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Joseph's instruments, calendars and timeframes as the engine sees them.
//!
//! - `syminfo.*` comes from the contract `Instrument` body both services
//!   already put in run bundles ([`symbol_info`]).
//! - The exchange calendar comes from the body's `calendar` id
//!   ([`calendar`]); continuous markets (`24x7`) have none.
//! - Symbols a script writes in `request.*` resolve to Joseph instrument ids
//!   ([`resolve_symbol`]), and Pine intervals map onto Joseph's supported
//!   timeframes ([`joseph_timeframe`]).

use joseph_market_core::calendar::{ExchangeCalendar, USBOND, XNSE, XNYS, XTAI};
use joseph_pine::{
    ExchangeCalendarAdapter, SessionCalendar, SymbolDetails, SymbolInfo, Timeframe, Unit,
};
use serde_json::Value;
use std::sync::Arc;

/// Venues of canonical instrument ids.
const VENUES: [&str; 18] = [
    "bybit",
    "okx",
    "coinbase",
    "kraken",
    "deriv",
    "binance",
    "hyperliquid",
    "lighter",
    "bitget",
    "mexc",
    "twse",
    "tpex",
    "nasdaq",
    "nyse",
    "cboe",
    "treasury",
    "mock",
    "nse",
];

/// Market types of canonical instrument ids.
const MARKET_TYPES: [&str; 6] = ["perp", "spot", "future", "stock", "etf", "rate"];

/// Joseph's chart timeframes as `(token, count, unit)`.
const TIMEFRAMES: [(&str, u32, Unit); 20] = [
    ("1s", 1, Unit::Second),
    ("5s", 5, Unit::Second),
    ("15s", 15, Unit::Second),
    ("30s", 30, Unit::Second),
    ("1m", 1, Unit::Minute),
    ("3m", 3, Unit::Minute),
    ("5m", 5, Unit::Minute),
    ("10m", 10, Unit::Minute),
    ("15m", 15, Unit::Minute),
    ("30m", 30, Unit::Minute),
    ("45m", 45, Unit::Minute),
    ("1h", 1, Unit::Hour),
    ("2h", 2, Unit::Hour),
    ("4h", 4, Unit::Hour),
    ("6h", 6, Unit::Hour),
    ("8h", 8, Unit::Hour),
    ("12h", 12, Unit::Hour),
    ("1d", 1, Unit::Day),
    ("1w", 1, Unit::Week),
    ("1M", 1, Unit::Month),
];

/// Returns `tf` with minutes that make whole hours written as hours
/// (Pine's "60" is Joseph's `1h`).
fn normalized(tf: Timeframe) -> Timeframe {
    match tf.unit {
        Unit::Minute if tf.count >= 60 && tf.count.is_multiple_of(60) => {
            Timeframe::new(tf.count / 60, Unit::Hour)
        }
        Unit::Second if tf.count >= 60 && tf.count.is_multiple_of(60) => {
            normalized(Timeframe::new(tf.count / 60, Unit::Minute))
        }
        Unit::Hour if tf.count == 24 => Timeframe::new(1, Unit::Day),
        Unit::Day if tf.count == 7 => Timeframe::new(1, Unit::Week),
        _ => tf,
    }
}

/// Returns Joseph's timeframe token for the Pine interval `tf`, or None when
/// Joseph has no such resolution.
pub fn joseph_timeframe(tf: Timeframe) -> Option<&'static str> {
    let tf = normalized(tf);
    TIMEFRAMES
        .iter()
        .find(|(_, count, unit)| *count == tf.count && *unit == tf.unit)
        .map(|(token, _, _)| *token)
}

/// Returns the Pine interval of Joseph's timeframe `token` (`5m`, `1h`,
/// `1d`, `1M`).
pub fn pine_timeframe(token: &str) -> Option<Timeframe> {
    TIMEFRAMES
        .iter()
        .find(|(name, _, _)| *name == token)
        .map(|(_, count, unit)| Timeframe::new(*count, *unit))
}

/// Returns whether `text` is a canonical `venue:market_type:id` instrument id.
pub fn is_instrument_id(text: &str) -> bool {
    let mut parts = text.splitn(3, ':');
    let (Some(venue), Some(market), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    VENUES.contains(&venue)
        && MARKET_TYPES.contains(&market)
        && (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
}

/// Resolves a symbol a script wrote in `request.*` against the chart's
/// instrument `chart` (a canonical id):
///
/// - a canonical id (`binance:spot:ETHUSDT`) stands for itself;
/// - `VENUE:TICKER` takes the chart's market type at that venue
///   (`BINANCE:ETHUSDT` on a `binance:perp:…` chart is
///   `binance:perp:ETHUSDT`);
/// - a bare `TICKER` takes the chart's venue and market type.
///
/// Returns None for anything else (a TradingView exchange Joseph does not
/// list, or a malformed ticker); the script then reads `na`.
pub fn resolve_symbol(text: &str, chart: &str) -> Option<String> {
    let text = text.trim();
    if is_instrument_id(text) {
        return Some(text.to_owned());
    }
    let mut chart_parts = chart.splitn(3, ':');
    let (Some(chart_venue), Some(chart_market)) = (chart_parts.next(), chart_parts.next()) else {
        return None;
    };
    let candidate = match text.split_once(':') {
        Some((venue, ticker)) => {
            let venue = venue.to_ascii_lowercase();
            format!("{venue}:{chart_market}:{ticker}")
        }
        None => format!("{chart_venue}:{chart_market}:{text}"),
    };
    is_instrument_id(&candidate).then_some(candidate)
}

/// Returns the text of JSON field `name`, or "".
fn text<'a>(body: &'a Value, name: &str) -> &'a str {
    body[name].as_str().unwrap_or_default()
}

/// Returns a decimal-text JSON field `name` as a float, or None.
fn number(body: &Value, name: &str) -> Option<f64> {
    match &body[name] {
        Value::String(text) => text.parse().ok(),
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
    .filter(|value: &f64| value.is_finite())
}

/// Returns the static exchange calendar with contract id `id`, None for a
/// continuous market.
fn exchange_calendar(id: &str) -> Option<&'static ExchangeCalendar> {
    match id {
        "XNYS" => Some(&XNYS),
        "XTAI" => Some(&XTAI),
        "XNSE" => Some(&XNSE),
        "USBOND" => Some(&USBOND),
        _ => None,
    }
}

/// Returns the exchange time zone and country of calendar `id`.
fn zone_of(id: &str) -> (&'static str, &'static str) {
    match id {
        "XNYS" | "USBOND" => ("America/New_York", "US"),
        "XTAI" => ("Asia/Taipei", "TW"),
        "XNSE" => ("Asia/Kolkata", "IN"),
        _ => ("UTC", ""),
    }
}

/// Returns the exchange calendar of an instrument `body`, None for a market
/// that trades around the clock.
pub fn calendar(body: &Value) -> Option<Arc<dyn SessionCalendar>> {
    exchange_calendar(text(body, "calendar")).map(|calendar| {
        Arc::new(ExchangeCalendarAdapter::new(calendar, false)) as Arc<dyn SessionCalendar>
    })
}

/// Returns Pine's symbol type of an instrument `body`: `stock`, `fund`,
/// `bond`, `forex`, `futures` or `crypto`.
fn kind_of(body: &Value) -> &'static str {
    let key = &body["key"];
    let market = text(key, "market_type");
    let asset = text(body, "asset_class");
    let venue = text(key, "venue");
    match market {
        "stock" => "stock",
        "etf" => "fund",
        "rate" => "bond",
        _ if venue == "deriv" && text(key, "venue_market_id").starts_with("frx") => "forex",
        "future" | "perp" if !matches!(asset, "CRYPTO" | "RWA" | "") => "futures",
        _ => "crypto",
    }
}

/// Returns `syminfo.*` of the contract `Instrument` `body`: the canonical id
/// as `tickerid` (so `syminfo.prefix` is the venue and `syminfo.ticker` the
/// venue's market id), the name, tick size, quote and base currencies, type,
/// lot size, contract multiplier, the calendar's time zone and country,
/// and the base volume type and root.
pub fn symbol_info(body: &Value) -> SymbolInfo {
    let key = &body["key"];
    let (timezone, country) = zone_of(text(body, "calendar"));
    let description = [text(body, "name"), text(body, "display_symbol")]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();
    SymbolInfo {
        tickerid: text(body, "instrument_id").to_owned(),
        description: description.to_owned(),
        mintick: number(body, "tick_size")
            .filter(|tick| *tick > 0.0)
            .unwrap_or(0.01),
        currency: text(key, "quote").to_owned(),
        basecurrency: text(key, "canonical_base").to_owned(),
        kind: kind_of(body).to_owned(),
        min_qty: number(body, "lot_size")
            .filter(|lot| *lot > 0.0)
            .unwrap_or(0.0),
        pointvalue: number(body, "contract_multiplier")
            .filter(|multiplier| *multiplier > 0.0)
            .unwrap_or(1.0),
        timezone: timezone.to_owned(),
        country: country.to_owned(),
        sector: String::new(),
        industry: String::new(),
        // Joseph bars carry base volume; fundamentals, ISINs, analyst data
        // and contract expiries are not in the catalogue and read `na`.
        details: SymbolDetails {
            volumetype: "base".to_owned(),
            root: text(key, "canonical_base").to_owned(),
            ..SymbolDetails::default()
        },
    }
}

/// Tests the instrument, symbol and timeframe mappings.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Maps Pine intervals onto Joseph's timeframes and back.
    #[test]
    fn maps_timeframes() {
        let tf = |text: &str| joseph_timeframe(Timeframe::parse(text).expect("interval"));
        assert_eq!(tf("60"), Some("1h"));
        assert_eq!(tf("240"), Some("4h"));
        assert_eq!(tf("D"), Some("1d"));
        assert_eq!(tf("1W"), Some("1w"));
        assert_eq!(tf("M"), Some("1M"));
        assert_eq!(tf("5"), Some("5m"));
        assert_eq!(tf("15S"), Some("15s"));
        assert_eq!(tf("7"), None);
        assert_eq!(tf("2D"), None);
        assert_eq!(pine_timeframe("4h"), Some(Timeframe::new(4, Unit::Hour)));
        assert_eq!(pine_timeframe("2d"), None);
    }

    /// Resolves canonical ids, venue-prefixed and bare tickers.
    #[test]
    fn resolves_symbols() {
        let chart = "binance:perp:BTCUSDT";
        assert_eq!(
            resolve_symbol("okx:spot:ETH-USDT", chart).as_deref(),
            Some("okx:spot:ETH-USDT")
        );
        assert_eq!(
            resolve_symbol("BINANCE:ETHUSDT", chart).as_deref(),
            Some("binance:perp:ETHUSDT")
        );
        assert_eq!(
            resolve_symbol("ETHUSDT", chart).as_deref(),
            Some("binance:perp:ETHUSDT")
        );
        assert_eq!(
            resolve_symbol("NASDAQ:AAPL", chart).as_deref(),
            Some("nasdaq:perp:AAPL")
        );
        assert_eq!(resolve_symbol("FX:EURUSD", chart), None);
        assert_eq!(resolve_symbol("bad ticker", chart), None);
    }

    /// Reads `syminfo` from a contract instrument.
    #[test]
    fn reads_symbol_info() {
        let body = json!({
            "instrument_id": "mock:stock:AAPL",
            "key": {"venue": "mock", "market_type": "stock", "venue_market_id": "AAPL",
                    "canonical_base": "AAPL", "quote": "USD"},
            "display_symbol": "AAPL", "name": "Apple", "tick_size": "0.01",
            "lot_size": "1", "contract_multiplier": "1", "asset_class": "EQUITY",
            "calendar": "XNYS",
        });
        let info = symbol_info(&body);
        assert_eq!(info.tickerid, "mock:stock:AAPL");
        assert_eq!(info.kind, "stock");
        assert_eq!(info.timezone, "America/New_York");
        assert_eq!(info.currency, "USD");
        assert_eq!(info.description, "Apple");
        assert!(calendar(&body).is_some());
        let crypto = json!({"key": {"market_type": "perp"}, "asset_class": "CRYPTO",
                            "calendar": "24x7"});
        assert_eq!(symbol_info(&crypto).kind, "crypto");
        assert!(calendar(&crypto).is_none());
    }
}
