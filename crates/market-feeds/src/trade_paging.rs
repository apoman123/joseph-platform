// SPDX-License-Identifier: MIT
//! Walks a venue's oldest-first trade history backwards to collect the
//! newest complete trades of a range, as Python's `suffix_by_chunks`.

use joseph_market_core::{MarketError, trades::TradeCoverage};
use std::future::Future;

/// First window length of the backward walk, in milliseconds.
const FIRST_WINDOW_MS: u64 = 5_000;

/// Collects the newest complete trades of `[start_ms, end_ms)` within
/// `max_pages` requests of `page`, which returns the prefix coverage of one
/// oldest-first request `(start, end)`. The range is walked backwards in
/// windows (four times longer after a window one page covered, up to
/// `max_window_ms`), each paged forwards to completion; a window that runs
/// out of pages or makes no progress is discarded and ends the walk, so
/// the result is a complete suffix of the range.
pub(crate) async fn suffix_by_chunks<F, Fut>(
    mut page: F,
    start_ms: u64,
    end_ms: u64,
    max_pages: u32,
    max_window_ms: u64,
) -> Result<TradeCoverage, MarketError>
where
    F: FnMut(u64, u64) -> Fut,
    Fut: Future<Output = Result<TradeCoverage, MarketError>>,
{
    let mut collected = Vec::new();
    let mut cover_from = end_ms;
    let mut pages = 0;
    let mut window = FIRST_WINDOW_MS;
    while cover_from > start_ms && pages < max_pages {
        let chunk_start = start_ms.max(cover_from.saturating_sub(window));
        let mut chunk = Vec::new();
        let mut cursor = chunk_start;
        let mut used = 0;
        let mut complete = false;
        while pages < max_pages {
            let coverage = page(cursor, cover_from).await?;
            pages += 1;
            used += 1;
            chunk.extend(coverage.trades);
            if coverage.to_ms >= cover_from {
                complete = true;
                break;
            }
            if coverage.to_ms <= cursor {
                break;
            }
            cursor = coverage.to_ms;
        }
        if !complete {
            break;
        }
        chunk.append(&mut collected);
        collected = chunk;
        cover_from = chunk_start;
        if used == 1 {
            window = max_window_ms.min(window * 4);
        }
    }
    Ok(TradeCoverage {
        trades: collected,
        from_ms: cover_from,
        to_ms: end_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_market_core::trades::{AggressorSide, Trade, coverage_from_prefix};
    use rust_decimal::Decimal;
    use std::sync::Mutex;

    /// Builds a trade at `ts_ms`.
    fn trade(ts_ms: u64) -> Trade {
        Trade {
            trade_id: ts_ms.to_string(),
            ts_ms,
            received_at_ms: ts_ms,
            price: Decimal::ONE,
            quantity: Decimal::ONE,
            quote_quantity: None,
            side: AggressorSide::Sell,
            aggregated: true,
        }
    }

    /// Pages each window forwards and stops at the budget with a complete
    /// suffix.
    #[tokio::test]
    async fn collects_a_complete_suffix() {
        let trades: Vec<Trade> = (0..200).map(|i| trade(i * 1_000)).collect();
        let calls = Mutex::new(Vec::new());
        let coverage = suffix_by_chunks(
            |start, end| {
                calls.lock().unwrap().push((start, end));
                let page: Vec<Trade> = trades
                    .iter()
                    .filter(|t| start <= t.ts_ms && t.ts_ms < end)
                    .take(3)
                    .cloned()
                    .collect();
                let full = page.len() == 3;
                async move { Ok(coverage_from_prefix(page, start, end, !full)) }
            },
            0,
            100_000,
            6,
            3_599_999,
        )
        .await
        .unwrap();
        // Each 5 s window holds 5 trades and needs 3 pages of 3; the budget
        // of 6 pages covers two windows.
        assert_eq!(coverage.to_ms, 100_000);
        assert_eq!(coverage.from_ms, 90_000);
        assert_eq!(coverage.trades.len(), 10);
        assert_eq!(calls.lock().unwrap()[0], (95_000, 100_000));
    }
}
