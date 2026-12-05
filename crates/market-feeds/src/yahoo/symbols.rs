// SPDX-License-Identifier: MIT
//! Mapping between Joseph instrument IDs and Yahoo tickers.
//!
//! US listings keep the Alpaca form of the existing US routes
//! (`nasdaq:stock:AAPL`, `nyse:stock:BRK.B`, `nyse:etf:SPY`); Yahoo writes a
//! share class with a hyphen (`BRK-B`). NSE listings use the NSE trading
//! symbol that the NIFTY 500 board shows, under the `nse` venue
//! (`nse:stock:RELIANCE` is Yahoo's `RELIANCE.NS`). The canonical ID syntax
//! has no `&`, so the `&` of an NSE symbol such as `M&M` is written `_`
//! (`nse:stock:M_M`); NSE symbols never contain `_`, so the mapping is
//! reversible.

use joseph_contracts::{Instrument, MarketType, Venue};
use joseph_market_core::{
    MarketError,
    calendar::{ExchangeCalendar, XNSE, XNYS},
};

/// Longest NSE trading symbol accepted.
const MAX_NSE_SYMBOL: usize = 20;

/// Returns whether `text` is an Alpaca-form US symbol, such as `AAPL` or
/// `BRK.B`: one to five capitals and an optional one-letter class.
fn us_symbol(text: &str) -> bool {
    let (base, class) = match text.split_once('.') {
        Some((base, class)) => (base, Some(class)),
        None => (text, None),
    };
    let letters = |part: &str| part.bytes().all(|byte| byte.is_ascii_uppercase());
    (1..=5).contains(&base.len())
        && letters(base)
        && class.is_none_or(|class| class.len() == 1 && letters(class))
}

/// Returns whether `text` is an NSE trading symbol as Joseph writes it:
/// capitals, digits, `-` and `_` (for `&`), starting with a capital or digit.
fn nse_symbol(text: &str) -> bool {
    (1..=MAX_NSE_SYMBOL).contains(&text.len())
        && text
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && text.bytes().all(|byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

/// Returns the Yahoo ticker of `instrument`: the hyphenated class form for
/// a Nasdaq, NYSE or Cboe BZX stock or ETF, or `{SYMBOL}.NS` for an NSE
/// stock or ETF. Returns InvalidRequest for anything else.
pub fn yahoo_ticker(instrument: &Instrument) -> Result<String, MarketError> {
    let id = instrument.venue_market_id();
    let listed = matches!(
        instrument.market_type(),
        MarketType::Stock | MarketType::Etf
    );
    match instrument.venue() {
        Venue::Nasdaq | Venue::Nyse | Venue::Cboe if listed && us_symbol(id) => {
            Ok(id.replace('.', "-"))
        }
        Venue::Nse if listed && nse_symbol(id) => Ok(format!("{}.NS", id.replace('_', "&"))),
        _ => Err(MarketError::InvalidRequest(
            "Yahoo serves Nasdaq, NYSE, Cboe BZX and NSE stocks and ETFs only",
        )),
    }
}

/// Returns the session calendar of an instrument Yahoo serves.
pub(crate) fn calendar(instrument: &Instrument) -> &'static ExchangeCalendar {
    if instrument.venue() == Venue::Nse {
        &XNSE
    } else {
        &XNYS
    }
}

/// Returns the Joseph instrument of the NSE trading `symbol` (as the index
/// publisher writes it, `&` included) with `market_type`, or None when the
/// symbol does not fit the ID syntax.
pub fn nse_instrument(symbol: &str, market_type: MarketType) -> Option<Instrument> {
    if symbol.contains('_') {
        return None;
    }
    let id = symbol.replace('&', "_");
    if !nse_symbol(&id) {
        return None;
    }
    Instrument::new(Venue::Nse, market_type, id).ok()
}

/// Returns the Joseph venue and listing label of a Yahoo `exchange` code:
/// Nasdaq tiers, NYSE, NYSE Arca and NYSE American (all `nyse`, as the
/// Alpaca routes list them) and Cboe BZX.
pub(crate) fn us_exchange(exchange: &str) -> Option<(Venue, &'static str)> {
    Some(match exchange {
        "NMS" | "NGM" | "NCM" | "NAS" => (Venue::Nasdaq, "Nasdaq"),
        "NYQ" | "NYS" => (Venue::Nyse, "NYSE"),
        "ASE" => (Venue::Nyse, "NYSE American"),
        "PCX" => (Venue::Nyse, "NYSE Arca"),
        "BTS" => (Venue::Cboe, "Cboe BZX"),
        _ => return None,
    })
}

/// Returns the Joseph venue and listing label of an exchange named in a
/// constituent list (`NASDAQ`, `NYSE`, `AMEX`), ignoring case.
pub(crate) fn us_listed_exchange(name: &str) -> Option<(Venue, &'static str)> {
    match name.trim().to_ascii_uppercase().as_str() {
        "NASDAQ" => Some((Venue::Nasdaq, "Nasdaq")),
        "NYSE" => Some((Venue::Nyse, "NYSE")),
        "AMEX" | "NYSE AMERICAN" => Some((Venue::Nyse, "NYSE American")),
        "CBOE" | "BATS" => Some((Venue::Cboe, "Cboe BZX")),
        _ => None,
    }
}

/// Returns the Joseph instrument of the Alpaca-form US `symbol` on `venue`
/// with `market_type`, or None when the symbol does not fit.
pub(crate) fn us_instrument(
    venue: Venue,
    market_type: MarketType,
    symbol: &str,
) -> Option<Instrument> {
    us_symbol(symbol)
        .then(|| Instrument::new(venue, market_type, symbol).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Maps US share classes and NSE ampersands both ways and rejects other venues.
    #[test]
    fn maps_joseph_ids_to_yahoo_tickers() {
        let ticker = |id: &str| yahoo_ticker(&id.parse().unwrap());
        assert_eq!(ticker("nasdaq:stock:AAPL").unwrap(), "AAPL");
        assert_eq!(ticker("nyse:stock:BRK.B").unwrap(), "BRK-B");
        assert_eq!(ticker("nyse:etf:SPY").unwrap(), "SPY");
        assert_eq!(ticker("cboe:etf:GOVT").unwrap(), "GOVT");
        assert_eq!(ticker("nse:stock:RELIANCE").unwrap(), "RELIANCE.NS");
        assert_eq!(ticker("nse:stock:M_M").unwrap(), "M&M.NS");
        assert_eq!(ticker("nse:stock:BAJAJ-AUTO").unwrap(), "BAJAJ-AUTO.NS");
        for rejected in [
            "binance:spot:BTCUSDT",
            "nasdaq:stock:aapl",
            "nasdaq:stock:TOOLONG",
            "nse:perp:RELIANCE",
            "twse:stock:2330",
            "nse:stock:-X",
        ] {
            assert!(ticker(rejected).is_err(), "{rejected}");
        }
        let mm = nse_instrument("M&M", MarketType::Stock).unwrap();
        assert_eq!(mm.to_string(), "nse:stock:M_M");
        assert!(nse_instrument("A_B", MarketType::Stock).is_none());
        assert_eq!(us_exchange("NMS"), Some((Venue::Nasdaq, "Nasdaq")));
        assert_eq!(us_exchange("PCX").map(|pair| pair.0), Some(Venue::Nyse));
        assert_eq!(us_exchange("BTS").map(|pair| pair.0), Some(Venue::Cboe));
        assert_eq!(us_exchange("NSI"), None);
        assert_eq!(
            us_instrument(Venue::Nyse, MarketType::Stock, "BRK.B")
                .unwrap()
                .to_string(),
            "nyse:stock:BRK.B"
        );
    }
}
