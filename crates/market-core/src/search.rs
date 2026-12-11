// SPDX-License-Identifier: MIT
//! Symbol-search ranking, a line-by-line port of the Python Market
//! service's `joseph/market_data/domain/search.py`.
//!
//! Both services rank `/v1/instruments` with these rules and are checked
//! against the same goldens (`crates/market-engine/fixtures/v1/
//! search-cases.json`, written by `tools/market_search_goldens.py`).
//! docs/WATCHLISTS_AND_SEARCH.md describes them for users.
//!
//! A query is folded before it is compared: letters are upper-cased and
//! their accents dropped, and separators (ASCII punctuation, spaces and a
//! few non-ASCII ones) are ignored. An `EXCHANGE:` prefix keeps one venue,
//! and a market type after it one product type. A row matches in tiers,
//! best first: an exact ticker (0), the base asset (1), a coin's name (2),
//! a ticker prefix (3), a coin-name prefix (4), a name or name-word prefix
//! (5), a ticker substring (6), a name or coin-name substring (7), every
//! query word somewhere (8), and a typo of a ticker or coin name (9) or of
//! a name word (10). Within a tier the caller's own symbols come first,
//! then status, coin size, base length, quote, venue order, native id and
//! instrument id.

use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};

/// The coin table shared with the Python service.
const COIN_TABLE: &str =
    include_str!("../../../joseph-market-engine/src/joseph/market_data/domain/coin_names.json");

/// Venues an `EXCHANGE:` prefix may name: the Python `Venue` values.
const VENUES: [&str; 17] = [
    "binance",
    "bybit",
    "okx",
    "coinbase",
    "kraken",
    "deriv",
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
];

/// Market types that may follow a venue prefix: the Python `MarketType` values.
const MARKET_TYPES: [&str; 6] = ["perp", "spot", "future", "stock", "etf", "rate"];

/// Preferred quote assets of otherwise equal matches.
const QUOTE_ORDER: [&str; 7] = ["USDT", "USDC", "USD", "FDUSD", "EUR", "BTC", "ETH"];

/// Worst tier at which the caller's own symbols are lifted first.
const PREFERRED_TIER_LIMIT: u8 = 8;

/// Most `prefer` ids a search considers.
pub const MAX_PREFER: usize = 500;

/// Non-ASCII characters read as separators, like ASCII punctuation.
const SEPARATORS: &str = "\u{a0}\u{3000}，、。：；／（）－·・–—‘’“”«»";

/// Half-open `[start, end)` span in code points.
pub type Span = [usize; 2];

/// Matched spans per field (`display_symbol`, `name`, `local_name`).
pub type Highlight = BTreeMap<&'static str, Vec<Span>>;

/// The searchable fields of one instrument.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct SearchRow {
    /// Canonical id text.
    pub instrument_id: String,
    /// Venue value, e.g. `binance`.
    pub venue: String,
    /// Market type value, e.g. `perp`.
    pub market_type: String,
    /// Native id, e.g. `BTCUSDT`.
    pub venue_market_id: String,
    /// Base asset, e.g. `BTC`.
    pub canonical_base: String,
    /// Quote asset, e.g. `USDT`.
    pub quote: String,
    /// Human-facing symbol.
    pub display_symbol: String,
    /// English issuer or series name, or empty.
    pub name: String,
    /// Name in the listing market's language, or empty.
    pub local_name: String,
    /// Contract status, e.g. `TRADING`.
    pub status: String,
    /// Contract asset class, e.g. `CRYPTO`.
    pub asset_class: String,
    /// Exchange that lists a security, or empty.
    pub listing_exchange: String,
}

/// A parsed search query.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Query {
    /// Venue of an `EXCHANGE:` prefix.
    pub venue: Option<String>,
    /// Market type after the venue prefix.
    pub market_type: Option<String>,
    /// The remaining search text, trimmed.
    pub text: String,
}

/// Coin names and size order (`coin_names.json`).
#[derive(Debug, Deserialize)]
pub struct CoinTable {
    /// Names by upper-case ticker.
    pub names: HashMap<String, Vec<String>>,
    /// Biggest coins first.
    pub size_order: Vec<String>,
}

/// The bundled coin table, parsed once.
static COINS: LazyLock<CoinTable> = LazyLock::new(|| {
    serde_json::from_str(COIN_TABLE).expect("the bundled coin_names.json is valid")
});

/// Returns the bundled coin table.
pub fn coin_table() -> &'static CoinTable {
    &COINS
}

/// Returns whether `ch` separates words: an ASCII character other than a
/// letter or digit, or one of the listed non-ASCII spaces and punctuation.
fn is_separator(ch: char) -> bool {
    if ch.is_ascii() {
        !ch.is_ascii_alphanumeric()
    } else {
        SEPARATORS.contains(ch)
    }
}

/// Maps an upper-case accented Latin letter `ch` to its plain letter.
fn unaccent(ch: char) -> char {
    match ch {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => 'A',
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => 'C',
        'Ď' | 'Đ' => 'D',
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => 'E',
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => 'G',
        'Ĥ' | 'Ħ' => 'H',
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => 'I',
        'Ĵ' => 'J',
        'Ķ' => 'K',
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => 'L',
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' => 'N',
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' => 'O',
        'Ŕ' | 'Ŗ' | 'Ř' => 'R',
        'Ś' | 'Ŝ' | 'Ş' | 'Š' => 'S',
        'Ţ' | 'Ť' | 'Ŧ' => 'T',
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => 'U',
        'Ŵ' => 'W',
        'Ý' | 'Ŷ' | 'Ÿ' => 'Y',
        'Ź' | 'Ż' | 'Ž' => 'Z',
        other => other,
    }
}

/// Upper-cases `text` and drops accents. Returns the folded characters and,
/// per folded character, the index of the original character it came from.
pub fn fold(text: &str) -> (Vec<char>, Vec<usize>) {
    let mut chars = Vec::with_capacity(text.len());
    let mut origins = Vec::with_capacity(text.len());
    for (index, ch) in text.chars().enumerate() {
        for upper in ch.to_uppercase() {
            chars.push(unaccent(upper));
            origins.push(index);
        }
    }
    (chars, origins)
}

/// Folds `text` and drops its separators.
pub fn compact(text: &str) -> String {
    fold(text)
        .0
        .into_iter()
        .filter(|ch| !is_separator(*ch))
        .collect()
}

/// Splits `text` into its folded words between separators.
pub fn words(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut current = String::new();
    for ch in fold(text).0 {
        if is_separator(ch) {
            if !current.is_empty() {
                found.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        found.push(current);
    }
    found
}

/// Splits an `EXCHANGE:` and a market-type prefix off `text`.
/// `binance:perp:BTCUSDT` reads as venue `binance`, type `perp` and text
/// `BTCUSDT`; text before a colon that is no venue stays search text.
pub fn parse_query(text: &str) -> Query {
    let rest = text.trim();
    let Some((head, tail)) = rest.split_once(':') else {
        return Query {
            text: rest.to_owned(),
            ..Query::default()
        };
    };
    let venue = head.trim().to_lowercase();
    if !VENUES.contains(&venue.as_str()) {
        return Query {
            text: rest.to_owned(),
            ..Query::default()
        };
    }
    let rest = tail.trim();
    if let Some((head, tail)) = rest.split_once(':') {
        let kind = head.trim().to_lowercase();
        if MARKET_TYPES.contains(&kind.as_str()) {
            return Query {
                venue: Some(venue),
                market_type: Some(kind),
                text: tail.trim().to_owned(),
            };
        }
    }
    Query {
        venue: Some(venue),
        market_type: None,
        text: rest.to_owned(),
    }
}

/// Counts the edits between `left` and `right` (optimal string alignment:
/// inserts, deletes, changes and swaps of neighbours).
pub fn edits(left: &[char], right: &[char]) -> usize {
    let (rows, cols) = (left.len(), right.len());
    let mut table = vec![vec![0usize; cols + 1]; rows + 1];
    for (i, row) in table.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in table[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=rows {
        for j in 1..=cols {
            let cost = usize::from(left[i - 1] != right[j - 1]);
            let mut best = (table[i - 1][j] + 1)
                .min(table[i][j - 1] + 1)
                .min(table[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                best = best.min(table[i - 2][j - 2] + 1);
            }
            table[i][j] = best;
        }
    }
    table[rows][cols]
}

/// Counts the letters of `needle`, with repeats, that `word` lacks: a lower
/// bound on their edits.
fn missing(needle: &[char], word: &[char]) -> usize {
    let distinct: HashSet<char> = needle.iter().copied().collect();
    distinct
        .into_iter()
        .map(|ch| {
            let want = needle.iter().filter(|other| **other == ch).count();
            let have = word.iter().filter(|other| **other == ch).count();
            want.saturating_sub(have)
        })
        .sum()
}

/// Returns whether `word`, or its start as long as `needle`, is at most
/// `most` edits from `needle`.
fn close(word: &str, needle: &[char], most: usize) -> bool {
    let word: Vec<char> = word.chars().collect();
    let size = needle.len();
    if word.len() + most < size {
        return false;
    }
    if word.len().abs_diff(size) <= most
        && missing(needle, &word) <= most
        && edits(&word, needle) <= most
    {
        return true;
    }
    word.len() > size
        && missing(needle, &word[..size]) <= most
        && edits(&word[..size], needle) <= most
}

/// The folded forms of a row that ranking compares.
struct Fields {
    /// Compact native id, display symbol, base and builder-dex coin.
    tickers: [String; 4],
    /// Compact names of the base coin (crypto rows only).
    coins: Vec<String>,
    /// Compact names.
    compact_names: Vec<String>,
    /// Compact names from each of their words onwards.
    name_suffixes: Vec<String>,
    /// Compact words of the names, four characters or more.
    name_words: Vec<String>,
    /// Upper-case venue.
    venue: String,
    /// Upper-case market type.
    market_type: String,
    /// Compact listing exchange, or empty.
    listing_exchange: String,
    /// Length of the compact base asset in characters.
    base_length: usize,
}

impl Fields {
    /// Folds the searchable fields of `row` with the coin names of `coins`.
    fn of(row: &SearchRow, coins: &CoinTable) -> Self {
        let names: Vec<&str> = [row.name.as_str(), row.local_name.as_str()]
            .into_iter()
            .filter(|name| !name.is_empty())
            .collect();
        let mut name_suffixes = Vec::new();
        let mut name_words = Vec::new();
        for name in &names {
            let parts = words(name);
            for start in 0..parts.len() {
                name_suffixes.push(parts[start..].concat());
            }
            name_words.extend(parts.into_iter().filter(|part| part.chars().count() >= 4));
        }
        let coin_names = if row.asset_class == "CRYPTO" {
            coins
                .names
                .get(&row.canonical_base.to_uppercase())
                .map(|names| names.iter().map(|name| compact(name)).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let base = compact(&row.canonical_base);
        let tail = row
            .venue_market_id
            .rsplit('/')
            .next()
            .unwrap_or(&row.venue_market_id);
        Self {
            base_length: base.chars().count(),
            tickers: [
                compact(&row.venue_market_id),
                compact(&row.display_symbol),
                base,
                compact(tail),
            ],
            coins: coin_names,
            compact_names: names.iter().map(|name| compact(name)).collect(),
            name_suffixes,
            name_words,
            venue: row.venue.to_uppercase(),
            market_type: row.market_type.to_uppercase(),
            listing_exchange: compact(&row.listing_exchange),
        }
    }
}

/// Returns whether query `word` is found in `fields`: a ticker, name or
/// coin name contains it, or it is the venue, the market type or the
/// listing exchange (three letters of the venue suffice).
fn word_found(word: &str, fields: &Fields) -> bool {
    fields
        .tickers
        .iter()
        .chain(&fields.compact_names)
        .chain(&fields.coins)
        .any(|text| text.contains(word))
        || word == fields.venue
        || word == fields.market_type
        || (word.chars().count() >= 3 && fields.venue.starts_with(word))
        || (!fields.listing_exchange.is_empty() && word == fields.listing_exchange)
}

/// Returns the typo tier of `fields` for the compact query `needle`: 9 for
/// a ticker or coin name, 10 for a word of a name. Only queries of four
/// ASCII letters or more qualify.
fn typo_tier(needle: &str, fields: &Fields) -> Option<u8> {
    let chars: Vec<char> = needle.chars().collect();
    if chars.len() < 4 || !chars.iter().all(char::is_ascii_alphabetic) {
        return None;
    }
    let most = if chars.len() >= 7 { 2 } else { 1 };
    if fields
        .tickers
        .iter()
        .chain(&fields.coins)
        .any(|word| close(word, &chars, most))
    {
        return Some(9);
    }
    fields
        .name_words
        .iter()
        .any(|word| close(word, &chars, most))
        .then_some(10)
}

/// Returns the match tier of `fields` for the compact query `needle` and
/// its `query_words` (lower is better), or None when the row does not
/// match. An empty query matches every row at tier 0.
fn tier(needle: &str, query_words: &[String], fields: &Fields) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let [native, display, base, tail] = &fields.tickers;
    let long_query = needle.chars().count() >= 3;
    if needle == native || needle == display || needle == tail {
        return Some(0);
    }
    if needle == base {
        return Some(1);
    }
    if fields.coins.iter().any(|coin| coin == needle) {
        return Some(2);
    }
    if fields
        .tickers
        .iter()
        .any(|ticker| ticker.starts_with(needle))
    {
        return Some(3);
    }
    if long_query && fields.coins.iter().any(|coin| coin.starts_with(needle)) {
        return Some(4);
    }
    if fields
        .name_suffixes
        .iter()
        .any(|suffix| suffix.starts_with(needle))
    {
        return Some(5);
    }
    if native.contains(needle) || display.contains(needle) {
        return Some(6);
    }
    if fields
        .compact_names
        .iter()
        .any(|name| name.contains(needle))
        || (long_query && fields.coins.iter().any(|coin| coin.contains(needle)))
    {
        return Some(7);
    }
    if query_words.len() >= 2 && query_words.iter().all(|word| word_found(word, fields)) {
        return Some(8);
    }
    typo_tier(needle, fields)
}

/// Returns the spans of `text` the compact query `needle` matched: its
/// first occurrence, else each query word's first occurrence, mapped back
/// to the original text, sorted and merged.
fn spans(text: &str, needle: &str, query_words: &[String]) -> Vec<Span> {
    let (folded, origins) = fold(text);
    let kept: Vec<(char, usize)> = folded
        .into_iter()
        .zip(origins)
        .filter(|(ch, _)| !is_separator(*ch))
        .collect();
    let hay: Vec<char> = kept.iter().map(|(ch, _)| *ch).collect();
    let find = |target: &str| {
        let target: Vec<char> = target.chars().collect();
        if target.is_empty() || target.len() > hay.len() {
            return None;
        }
        (0..=hay.len() - target.len())
            .find(|start| hay[*start..*start + target.len()] == target[..])
            .map(|start| (start, target.len()))
    };
    let targets: Vec<&str> = if find(needle).is_some() {
        vec![needle]
    } else {
        query_words.iter().map(String::as_str).collect()
    };
    let mut found: Vec<Span> = targets
        .into_iter()
        .filter_map(find)
        .map(|(start, length)| [kept[start].1, kept[start + length - 1].1 + 1])
        .collect();
    found.sort_unstable();
    let mut merged: Vec<Span> = Vec::new();
    for span in found {
        match merged.last_mut() {
            Some(last) if span[0] <= last[1] => last[1] = last[1].max(span[1]),
            _ => merged.push(span),
        }
    }
    merged
}

/// Returns the matched spans of the displayed fields of `row` for the
/// query `text` (without prefixes); fields without a match are left out.
pub fn highlight(row: &SearchRow, text: &str) -> Highlight {
    let needle = compact(text);
    let query_words = words(text);
    let mut result = Highlight::new();
    if needle.is_empty() {
        return result;
    }
    for (field, value) in [
        ("display_symbol", &row.display_symbol),
        ("name", &row.name),
        ("local_name", &row.local_name),
    ] {
        if value.is_empty() {
            continue;
        }
        let found = spans(value, &needle, &query_words);
        if !found.is_empty() {
            result.insert(field, found);
        }
    }
    result
}

/// Filters and limits of one search.
#[derive(Clone, Copy, Debug)]
pub struct SearchOptions<'a> {
    /// Configured venues, best first (a tie breaker).
    pub venue_order: &'a [String],
    /// Market-type filter of the request.
    pub market_type: Option<&'a str>,
    /// The caller's own instrument ids; the first [`MAX_PREFER`] count.
    pub prefer: &'a [String],
    /// Most results.
    pub limit: usize,
}

/// Ranked matches of one search.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SearchResult {
    /// Positions of the matching rows in the input, best first.
    pub indices: Vec<usize>,
    /// Matched spans by instrument id in result order, or None when the
    /// query had no text.
    pub highlights: Option<Vec<(String, Highlight)>>,
}

/// Sort key of a match, ascending: preferred, tier, status, coin size,
/// base-length gap, quote, venue order, native id and instrument id.
type RankKey = (u8, u8, u8, usize, usize, usize, usize, String, String);

/// Returns the search rank of a contract `status`: tradable first.
fn status_rank(status: &str) -> u8 {
    match status {
        "TRADING" => 0,
        "PRE_LAUNCH" => 1,
        "HALTED" => 2,
        "DELISTED" => 4,
        _ => 3,
    }
}

/// Filters `rows` by the prefixes of `query` and `options`, ranks them
/// with the coin table `coins` and keeps the best `options.limit`.
pub fn search_with(
    rows: &[SearchRow],
    query: &Query,
    options: &SearchOptions<'_>,
    coins: &CoinTable,
) -> SearchResult {
    let needle = compact(&query.text);
    let needle_length = needle.chars().count();
    let query_words = words(&query.text);
    let preferred: HashSet<&str> = options
        .prefer
        .iter()
        .take(MAX_PREFER)
        .map(String::as_str)
        .collect();
    let venue_rank = |venue: &str| {
        options
            .venue_order
            .iter()
            .rposition(|item| item == venue)
            .unwrap_or(options.venue_order.len())
    };
    let size_rank = |base: &str| {
        coins
            .size_order
            .iter()
            .position(|coin| coin == base)
            .unwrap_or(coins.size_order.len())
    };
    let mut keyed: Vec<(RankKey, usize)> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            query.venue.as_ref().is_none_or(|venue| row.venue == *venue)
                && query
                    .market_type
                    .as_ref()
                    .is_none_or(|kind| row.market_type == *kind)
                && options
                    .market_type
                    .is_none_or(|kind| row.market_type == kind)
        })
        .filter_map(|(index, row)| {
            let fields = Fields::of(row, coins);
            let found = tier(&needle, &query_words, &fields)?;
            let lifted =
                preferred.contains(row.instrument_id.as_str()) && found <= PREFERRED_TIER_LIMIT;
            let size = if row.asset_class == "CRYPTO" {
                size_rank(&row.canonical_base.to_uppercase())
            } else {
                coins.size_order.len()
            };
            let gap = if needle.is_empty() {
                0
            } else {
                fields.base_length.abs_diff(needle_length)
            };
            let quote = row.quote.to_uppercase();
            let quote = QUOTE_ORDER
                .iter()
                .position(|item| *item == quote)
                .unwrap_or(QUOTE_ORDER.len());
            let key = (
                u8::from(!lifted),
                found,
                status_rank(&row.status),
                size,
                gap,
                quote,
                venue_rank(&row.venue),
                row.venue_market_id.to_uppercase(),
                row.instrument_id.clone(),
            );
            Some((key, index))
        })
        .collect();
    keyed.sort();
    let indices: Vec<usize> = keyed
        .into_iter()
        .take(options.limit)
        .map(|(_, index)| index)
        .collect();
    if needle.is_empty() {
        return SearchResult {
            indices,
            highlights: None,
        };
    }
    let highlights = indices
        .iter()
        .filter_map(|index| {
            let row = &rows[*index];
            let found = highlight(row, &query.text);
            (!found.is_empty()).then(|| (row.instrument_id.clone(), found))
        })
        .collect();
    SearchResult {
        indices,
        highlights: Some(highlights),
    }
}

/// Filters and ranks `rows` for `query` with the bundled coin table.
pub fn search(rows: &[SearchRow], query: &Query, options: &SearchOptions<'_>) -> SearchResult {
    search_with(rows, query, options, coin_table())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a crypto row `venue:kind:native` with `base` and `quote`.
    fn pair(venue: &str, kind: &str, native: &str, base: &str, quote: &str) -> SearchRow {
        SearchRow {
            instrument_id: format!("{venue}:{kind}:{native}"),
            venue: venue.into(),
            market_type: kind.into(),
            venue_market_id: native.into(),
            canonical_base: base.into(),
            quote: quote.into(),
            display_symbol: native.into(),
            status: "TRADING".into(),
            asset_class: "CRYPTO".into(),
            ..SearchRow::default()
        }
    }

    /// Ranks `rows` for `text` and returns the ids.
    fn ids(rows: &[SearchRow], text: &str, prefer: &[String]) -> Vec<String> {
        let venues = vec!["binance".to_owned(), "okx".to_owned()];
        let options = SearchOptions {
            venue_order: &venues,
            market_type: None,
            prefer,
            limit: 500,
        };
        search(rows, &parse_query(text), &options)
            .indices
            .into_iter()
            .map(|index| rows[index].instrument_id.clone())
            .collect()
    }

    /// Folds case and accents and keeps each character's origin.
    #[test]
    fn folds_case_accents_and_separators() {
        let (chars, origins) = fold("Straße");
        assert_eq!(chars.iter().collect::<String>(), "STRASSE");
        assert_eq!(origins, [0, 1, 2, 3, 4, 4, 5]);
        assert_eq!(compact("Itaú S&P 500"), "ITAUSP500");
        assert_eq!(words("Kotak-Mahindra  Bank"), ["KOTAK", "MAHINDRA", "BANK"]);
        let chars = |text: &str| text.chars().collect::<Vec<_>>();
        assert_eq!(edits(&chars("RELIANCE"), &chars("RELAINCE")), 1);
        assert_eq!(edits(&chars("ABC"), &[]), 3);
    }

    /// Splits venue and market-type prefixes off a query.
    #[test]
    fn parses_exchange_prefixes() {
        assert_eq!(
            parse_query(" Binance : perp : btc "),
            Query {
                venue: Some("binance".into()),
                market_type: Some("perp".into()),
                text: "btc".into(),
            }
        );
        assert_eq!(parse_query("xyz:tsla").text, "xyz:tsla");
        assert_eq!(parse_query("nse:vix").venue, None);
        assert_eq!(parse_query("okx:").venue.as_deref(), Some("okx"));
    }

    /// Ranks tiers, coin names, prefixes, own symbols and typos.
    #[test]
    fn ranks_by_tier_then_size() {
        let rows = vec![
            pair("binance", "perp", "BTCDOMUSDT", "BTCDOM", "USDT"),
            pair("binance", "spot", "BTCEUR", "BTC", "EUR"),
            pair("okx", "spot", "BTC-USDT", "BTC", "USDT"),
            pair("binance", "perp", "BTCUSDT", "BTC", "USDT"),
            pair("binance", "perp", "ETHUSDT", "ETH", "USDT"),
            pair("binance", "perp", "SOLUSDT", "SOL", "USDT"),
        ];
        assert_eq!(
            ids(&rows, "btc", &[]),
            [
                "binance:perp:BTCUSDT",
                "okx:spot:BTC-USDT",
                "binance:spot:BTCEUR",
                "binance:perp:BTCDOMUSDT"
            ]
        );
        assert_eq!(ids(&rows, "bitcoin", &[])[0], "binance:perp:BTCUSDT");
        assert_eq!(ids(&rows, "usdt eth", &[]), ["binance:perp:ETHUSDT"]);
        assert_eq!(ids(&rows, "solanna", &[]), ["binance:perp:SOLUSDT"]);
        assert_eq!(ids(&rows, "okx:", &[]), ["okx:spot:BTC-USDT"]);
        assert_eq!(
            ids(&rows, "binance:", &[])[..3],
            [
                "binance:perp:BTCUSDT",
                "binance:spot:BTCEUR",
                "binance:perp:ETHUSDT"
            ]
        );
        let prefer = vec!["binance:perp:BTCDOMUSDT".to_owned()];
        assert_eq!(ids(&rows, "btc", &prefer)[0], "binance:perp:BTCDOMUSDT");
        assert!(ids(&rows, "eth", &prefer) == ["binance:perp:ETHUSDT"]);
    }

    /// Maps highlights back to code points of the shown text.
    #[test]
    fn highlights_original_spans() {
        let mut row = pair("okx", "spot", "BTC-USDT", "BTC", "USDT");
        row.name = "Itaú Unibanco".into();
        let expected = |field: &'static str, spans: Vec<Span>| Highlight::from([(field, spans)]);
        assert_eq!(
            highlight(&row, "btcusdt"),
            expected("display_symbol", vec![[0, 8]])
        );
        assert_eq!(
            highlight(&row, "usdt btc"),
            expected("display_symbol", vec![[0, 3], [4, 8]])
        );
        assert_eq!(highlight(&row, "itau"), expected("name", vec![[0, 4]]));
        assert!(highlight(&row, "bitcoin").is_empty());
    }

    /// Loads the bundled coin table with the biggest coins first.
    #[test]
    fn bundles_the_coin_table() {
        assert_eq!(coin_table().size_order[..2], ["BTC", "ETH"]);
        assert!(coin_table().names["ETH"].contains(&"Ethereum".to_owned()));
    }
}
