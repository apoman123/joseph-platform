// SPDX-License-Identifier: MIT
//! The market overview heatmap: Market's overview boards grouped by sector
//! and laid out with `joseph-terminal-web`'s squarified treemap.

use crate::viewport::Rect;
use joseph_terminal_web::treemap_layout;
use serde::Deserialize;
use std::collections::BTreeMap;

/// Performance periods, in the order of each tile's `change` values.
pub const PERIODS: [&str; 7] = ["1D", "1W", "1M", "3M", "6M", "YTD", "1Y"];

/// Percent change at which a period's color is fully saturated.
pub const SATURATION: [f64; 7] = [3.0, 6.0, 10.0, 20.0, 25.0, 30.0, 30.0];

/// Height of a sector's title strip.
pub const HEADER_H: f64 = 18.0;

/// Smallest sector drawn in place on the full board; smaller ones are
/// listed as buttons instead.
const MIN_SECTOR: (f64, f64) = (88.0, 66.0);

/// One instrument of a board.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct OverviewTile {
    /// Ticker shown on the tile.
    pub ticker: String,
    /// Issuer or asset name.
    pub name: String,
    /// Sector the tile is grouped under.
    pub sector: String,
    /// Market capitalization or volume; `None` when unknown.
    pub weight: Option<f64>,
    /// Latest price in the board currency.
    pub price: f64,
    /// Percent change per period of [`PERIODS`]; `None` when unavailable.
    pub change: Vec<Option<f64>>,
}

/// One market board.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Board {
    /// Market name, such as "US Markets".
    pub label: String,
    /// Universe description.
    pub universe: String,
    /// Price currency.
    pub currency: String,
    /// Instruments.
    pub tiles: Vec<OverviewTile>,
}

/// Reads Market's overview boards from `text`, in the order US, India,
/// crypto, then any others by ID.
pub fn parse_boards(text: &str) -> Result<Vec<(String, Board)>, String> {
    let map: BTreeMap<String, Board> =
        serde_json::from_str(text).map_err(|err| format!("unexpected overview: {err}"))?;
    let rank = |id: &str| {
        ["us", "india", "crypto"]
            .iter()
            .position(|known| *known == id)
    };
    let mut boards: Vec<_> = map.into_iter().collect();
    boards.sort_by_key(|(id, _)| (rank(id).unwrap_or(usize::MAX), id.clone()));
    Ok(boards)
}

/// A tile placed on the board.
#[derive(Clone, Debug, PartialEq)]
pub struct TileBox {
    /// Ticker.
    pub ticker: String,
    /// Name.
    pub name: String,
    /// Where it is, relative to the board.
    pub rect: Rect,
    /// Change in the selected period.
    pub change: Option<f64>,
    /// Latest price.
    pub price: f64,
    /// Background CSS color.
    pub color: String,
    /// Instrument the tile opens on the chart, when Market serves one.
    pub instrument_id: Option<String>,
}

/// A sector placed on the board.
#[derive(Clone, Debug, PartialEq)]
pub struct SectorBox {
    /// Sector name.
    pub name: String,
    /// Where it is, relative to the board.
    pub rect: Rect,
    /// Its tiles, largest first.
    pub tiles: Vec<TileBox>,
}

/// The laid-out board.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoardLayout {
    /// Sectors drawn in place.
    pub sectors: Vec<SectorBox>,
    /// Sectors too small to draw, offered as buttons.
    pub overflow: Vec<String>,
    /// Whether weights were unknown and tiles are equal-sized.
    pub equal_weight: bool,
}

/// Returns the instrument a tile of board `board_id` opens: crypto tickers
/// chart their Binance spot USDT pair; other boards have no chart source.
pub fn chart_instrument(board_id: &str, ticker: &str) -> Option<String> {
    (board_id == "crypto").then(|| format!("binance:spot:{ticker}USDT"))
}

/// Returns the CSS color of `change` percent when `limit` percent saturates.
pub fn color(change: Option<f64>, limit: f64) -> String {
    let neutral = (0x2a, 0x2d, 0x31);
    let Some(change) = change.filter(|c| c.is_finite() && *c != 0.0) else {
        return format!("rgb({},{},{})", neutral.0, neutral.1, neutral.2);
    };
    let target = if change > 0.0 {
        (0x1f, 0x9e, 0x75)
    } else {
        (0xd0, 0x4a, 0x42)
    };
    let t = (change.abs() / limit.max(1e-9)).min(1.0);
    let mix = |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as i32;
    format!(
        "rgb({},{},{})",
        mix(neutral.0, target.0),
        mix(neutral.1, target.1),
        mix(neutral.2, target.2)
    )
}

/// Returns the squarified rectangles of `weights` in `area`.
fn treemap(weights: &[f64], area: Rect) -> Vec<Rect> {
    treemap_layout(weights, area.w, area.h)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|r| Rect {
            x: area.x + r[0],
            y: area.y + r[1],
            w: r[2],
            h: r[3],
        })
        .collect()
}

/// Lays out board `board_id` for period index `period` on a `width` by
/// `height` board, showing only `sector` when one is zoomed. Tiles without a
/// weight take the smallest known weight; when most are unknown every tile
/// has the same size.
pub fn layout_board(
    board_id: &str,
    board: &Board,
    period: usize,
    sector: Option<&str>,
    width: f64,
    height: f64,
) -> BoardLayout {
    let known: Vec<f64> = board
        .tiles
        .iter()
        .filter_map(|t| t.weight.filter(|w| *w > 0.0))
        .collect();
    let equal_weight = known.len() * 2 < board.tiles.len();
    let smallest = known.iter().copied().fold(f64::INFINITY, f64::min);
    let size = |tile: &OverviewTile| {
        if equal_weight {
            1.0
        } else {
            tile.weight.filter(|w| *w > 0.0).unwrap_or(smallest)
        }
    };
    let mut groups: Vec<(String, Vec<&OverviewTile>)> = Vec::new();
    for tile in &board.tiles {
        match groups.iter_mut().find(|(name, _)| *name == tile.sector) {
            Some((_, members)) => members.push(tile),
            None => groups.push((tile.sector.clone(), vec![tile])),
        }
    }
    if let Some(zoomed) = sector {
        groups.retain(|(name, _)| name == zoomed);
    }
    for (_, members) in &mut groups {
        members.sort_by(|a, b| size(b).total_cmp(&size(a)));
    }
    let total = |members: &[&OverviewTile]| members.iter().map(|t| size(t)).sum::<f64>();
    let board_area = Rect {
        x: 0.0,
        y: 0.0,
        w: width,
        h: height,
    };
    let mut layout = BoardLayout {
        equal_weight,
        ..BoardLayout::default()
    };
    if sector.is_none() {
        let sizes: Vec<f64> = groups.iter().map(|(_, m)| total(m)).collect();
        let first = treemap(&sizes, board_area);
        let mut kept = Vec::new();
        for ((name, members), rect) in groups.into_iter().zip(first) {
            if rect.w < MIN_SECTOR.0 || rect.h < MIN_SECTOR.1 {
                layout.overflow.push(name);
            } else {
                kept.push((name, members));
            }
        }
        groups = kept;
    }
    let limit = SATURATION.get(period).copied().unwrap_or(10.0);
    let sizes: Vec<f64> = groups.iter().map(|(_, m)| total(m)).collect();
    for ((name, members), rect) in groups.into_iter().zip(treemap(&sizes, board_area)) {
        let inner = Rect {
            x: rect.x + 1.0,
            y: rect.y + HEADER_H,
            w: (rect.w - 2.0).max(1.0),
            h: (rect.h - HEADER_H - 1.0).max(1.0),
        };
        let weights: Vec<f64> = members.iter().map(|t| size(t)).collect();
        let tiles = members
            .iter()
            .zip(treemap(&weights, inner))
            .map(|(tile, rect)| {
                let change = tile.change.get(period).copied().flatten();
                TileBox {
                    ticker: tile.ticker.clone(),
                    name: tile.name.clone(),
                    rect,
                    change,
                    price: tile.price,
                    color: color(change, limit),
                    instrument_id: chart_instrument(board_id, &tile.ticker),
                }
            })
            .collect();
        layout.sectors.push(SectorBox { name, rect, tiles });
    }
    layout
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the market engine's overview fixture.
    fn boards() -> Vec<(String, Board)> {
        parse_boards(include_str!("../../market-engine/fixtures/overview.json")).unwrap()
    }

    /// Boards come in a fixed order with their tiles.
    #[test]
    fn reads_the_fixture() {
        let boards = boards();
        let ids: Vec<&str> = boards.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["us", "india", "crypto"]);
        assert!(boards.iter().all(|(_, b)| !b.tiles.is_empty()));
        assert!(parse_boards("[]").is_err());
    }

    /// Sector areas follow their weights and tiles stay inside sectors.
    #[test]
    fn lays_out_sectors_and_tiles() {
        let boards = boards();
        let (id, crypto) = &boards[2];
        let layout = layout_board(id, crypto, 0, None, 900.0, 600.0);
        assert!(!layout.equal_weight);
        let tiles: usize = layout.sectors.iter().map(|s| s.tiles.len()).sum();
        assert!(layout.overflow.is_empty());
        assert_eq!(tiles, crypto.tiles.len());
        let area: f64 = layout.sectors.iter().map(|s| s.rect.w * s.rect.h).sum();
        assert!(area <= 900.0 * 600.0 + 1e-6);
        for sector in &layout.sectors {
            for tile in &sector.tiles {
                assert!(tile.rect.x >= sector.rect.x - 1e-6);
                assert!(tile.rect.y >= sector.rect.y + HEADER_H - 1e-6);
                assert!(tile.rect.x + tile.rect.w <= sector.rect.x + sector.rect.w + 1e-6);
            }
        }
        let btc = layout
            .sectors
            .iter()
            .flat_map(|s| &s.tiles)
            .find(|t| t.ticker == "BTC")
            .unwrap();
        assert_eq!(btc.instrument_id.as_deref(), Some("binance:spot:BTCUSDT"));
        let zoomed = layout_board(id, crypto, 0, Some("DeFi"), 900.0, 600.0);
        assert_eq!(zoomed.sectors.len(), 1);
        assert_eq!(zoomed.sectors[0].rect.w, 900.0);
        let tiny = layout_board(id, crypto, 0, None, 120.0, 90.0);
        assert!(!tiny.overflow.is_empty());
        let (us_id, us) = &boards[0];
        assert!(
            layout_board(us_id, us, 0, None, 900.0, 600.0).sectors[0].tiles[0]
                .instrument_id
                .is_none()
        );
    }

    /// Colors saturate at the period limit and stay neutral without data.
    #[test]
    fn colors() {
        assert_eq!(color(None, 3.0), "rgb(42,45,49)");
        assert_eq!(color(Some(0.0), 3.0), "rgb(42,45,49)");
        assert_eq!(color(Some(9.0), 3.0), "rgb(31,158,117)");
        assert_eq!(color(Some(-3.0), 3.0), "rgb(208,74,66)");
    }
}
