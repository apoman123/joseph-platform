// SPDX-License-Identifier: AGPL-3.0-only
//! The watchlist and symbol search results: rows of instruments with their
//! latest Market snapshot, and the instrument search response.

use serde::Deserialize;
use serde_json::Value;

/// One watchlist row.
#[derive(Clone, Debug, PartialEq)]
pub struct WatchRow {
    /// Canonical instrument ID.
    pub instrument_id: String,
    /// Latest price as Market spelled it.
    pub last: Option<String>,
    /// 24 hour change in percent.
    pub change_pct: Option<f64>,
}

/// The watchlist rows in display order, without duplicates.
#[derive(Clone, Debug, PartialEq)]
pub struct Watchlist {
    /// Rows.
    rows: Vec<WatchRow>,
}

impl Default for Watchlist {
    /// Returns the starter list of fixture-served Binance instruments.
    fn default() -> Self {
        let mut list = Watchlist { rows: Vec::new() };
        for id in [
            "binance:spot:BTCUSDT",
            "binance:spot:ETHUSDT",
            "binance:perp:BTCUSDT",
            "binance:perp:ETHUSDT",
            "binance:perp:XAUUSDT",
        ] {
            list.add(id);
        }
        list
    }
}

impl Watchlist {
    /// Returns the rows.
    pub fn rows(&self) -> &[WatchRow] {
        &self.rows
    }

    /// Returns whether `instrument_id` is listed.
    pub fn contains(&self, instrument_id: &str) -> bool {
        self.rows
            .iter()
            .any(|row| row.instrument_id == instrument_id)
    }

    /// Appends `instrument_id` unless listed. Returns whether it was added.
    pub fn add(&mut self, instrument_id: &str) -> bool {
        if instrument_id.is_empty() || self.contains(instrument_id) {
            return false;
        }
        self.rows.push(WatchRow {
            instrument_id: instrument_id.to_string(),
            last: None,
            change_pct: None,
        });
        true
    }

    /// Removes `instrument_id`. Returns whether it was listed.
    pub fn remove(&mut self, instrument_id: &str) -> bool {
        let before = self.rows.len();
        self.rows.retain(|row| row.instrument_id != instrument_id);
        self.rows.len() != before
    }

    /// Applies a contract `MarketSnapshot` body `text` to its row. Returns
    /// whether a row changed.
    pub fn apply_snapshot(&mut self, text: &str) -> bool {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        let Some(id) = value.get("instrument_id").and_then(Value::as_str) else {
            return false;
        };
        let last = value.get("last").and_then(Value::as_str).map(str::to_owned);
        let change_pct = value
            .get("change_24h_pct")
            .and_then(Value::as_str)
            .and_then(|text| text.parse().ok());
        match self.rows.iter_mut().find(|row| row.instrument_id == id) {
            Some(row) if row.last != last || row.change_pct != change_pct => {
                row.last = last;
                row.change_pct = change_pct;
                true
            }
            _ => false,
        }
    }
}

/// Returns the symbol of `instrument_id`, such as `BTCUSDT`.
pub fn symbol(instrument_id: &str) -> &str {
    instrument_id.rsplit(':').next().unwrap_or(instrument_id)
}

/// Returns a short market label of `instrument_id`, such as `Binance spot`.
pub fn market_label(instrument_id: &str) -> String {
    let mut parts = instrument_id.split(':');
    let venue = parts.next().unwrap_or_default();
    let kind = parts.next().unwrap_or_default();
    let mut venue_title = venue.to_string();
    if let Some(first) = venue_title.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    format!("{venue_title} {kind}")
}

/// One symbol search result.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SearchHit {
    /// Canonical instrument ID.
    pub instrument_id: String,
    /// Symbol shown to people.
    pub display_symbol: String,
    /// Optional name.
    #[serde(default)]
    pub name: Option<String>,
}

/// Reads a contract `InstrumentList` from `text`.
pub fn parse_search(text: &str) -> Result<Vec<SearchHit>, String> {
    /// The list wrapper.
    #[derive(Deserialize)]
    struct List {
        /// The instruments.
        instruments: Vec<SearchHit>,
    }
    serde_json::from_str::<List>(text)
        .map(|list| list.instruments)
        .map_err(|err| format!("unexpected instrument list: {err}"))
}

/// Returns search hits for `query`: Market's `hits` first, then watchlist
/// rows whose symbol contains the query (Market's catalog may not list every
/// series it serves, such as fixture spot pairs).
pub fn merge_hits(query: &str, hits: Vec<SearchHit>, watchlist: &Watchlist) -> Vec<SearchHit> {
    let needle = query.trim().to_ascii_uppercase();
    let mut out = hits;
    for row in watchlist.rows() {
        let sym = symbol(&row.instrument_id);
        if sym.contains(&needle) && !out.iter().any(|hit| hit.instrument_id == row.instrument_id) {
            out.push(SearchHit {
                instrument_id: row.instrument_id.clone(),
                display_symbol: sym.to_string(),
                name: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows are unique and take snapshot prices.
    #[test]
    fn rows_and_snapshots() {
        let mut list = Watchlist::default();
        assert!(!list.add("binance:spot:BTCUSDT"));
        assert!(list.add("binance:perp:SOLUSDT"));
        assert!(list.remove("binance:perp:SOLUSDT"));
        assert!(!list.remove("binance:perp:SOLUSDT"));
        let snapshot = r#"{"instrument_id":"binance:perp:ETHUSDT","last":"60568.71","change_24h_pct":"0.401"}"#;
        assert!(list.apply_snapshot(snapshot));
        assert!(!list.apply_snapshot(snapshot));
        let row = list
            .rows()
            .iter()
            .find(|r| r.instrument_id == "binance:perp:ETHUSDT")
            .unwrap();
        assert_eq!(row.last.as_deref(), Some("60568.71"));
        assert_eq!(row.change_pct, Some(0.401));
        assert!(!list.apply_snapshot("nope"));
    }

    /// Labels and searches combine Market's catalog with the watchlist.
    #[test]
    fn labels_and_search() {
        assert_eq!(symbol("binance:perp:BTCUSDT"), "BTCUSDT");
        assert_eq!(market_label("binance:perp:BTCUSDT"), "Binance perp");
        let hits = parse_search(
            r#"{"instruments":[{"instrument_id":"binance:perp:ETHUSDT","display_symbol":"ETHUSDT","name":null}],"as_of_ms":1}"#,
        )
        .unwrap();
        let merged = merge_hits("eth", hits, &Watchlist::default());
        let ids: Vec<&str> = merged.iter().map(|h| h.instrument_id.as_str()).collect();
        assert_eq!(ids, ["binance:perp:ETHUSDT", "binance:spot:ETHUSDT"]);
        assert!(parse_search("{}").is_err());
    }
}
