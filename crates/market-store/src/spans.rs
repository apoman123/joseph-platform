// SPDX-License-Identifier: AGPL-3.0-only
//! Half-open span arithmetic matching the Python `candle_rules` helpers.

use crate::Span;

/// Unites `spans` in any order into disjoint ascending spans. Empty spans are
/// dropped and touching spans are joined.
pub fn merge_spans(spans: impl IntoIterator<Item = Span>) -> Vec<Span> {
    let mut sorted: Vec<Span> = spans
        .into_iter()
        .filter(|span| span.to_ms > span.from_ms)
        .collect();
    sorted.sort_unstable();
    let mut out: Vec<Span> = Vec::with_capacity(sorted.len());
    for span in sorted {
        match out.last_mut() {
            Some(last) if span.from_ms <= last.to_ms => last.to_ms = last.to_ms.max(span.to_ms),
            _ => out.push(span),
        }
    }
    out
}

/// Clips disjoint ascending `spans` to `[from_ms, to_ms)`, dropping spans
/// left empty.
pub fn clip_spans(spans: &[Span], from_ms: u64, to_ms: u64) -> Vec<Span> {
    spans
        .iter()
        .map(|span| Span::new(span.from_ms.max(from_ms), span.to_ms.min(to_ms)))
        .filter(|span| span.to_ms > span.from_ms)
        .collect()
}

/// Removes `holes` from `spans`, both in any order, returning the disjoint
/// ascending remainder.
pub fn subtract_spans(
    spans: impl IntoIterator<Item = Span>,
    holes: impl IntoIterator<Item = Span>,
) -> Vec<Span> {
    let mut remainder = merge_spans(spans);
    for hole in merge_spans(holes) {
        let mut cut = Vec::with_capacity(remainder.len() + 1);
        for span in remainder {
            if span.to_ms <= hole.from_ms || span.from_ms >= hole.to_ms {
                cut.push(span);
                continue;
            }
            if span.from_ms < hole.from_ms {
                cut.push(Span::new(span.from_ms, hole.from_ms));
            }
            if span.to_ms > hole.to_ms {
                cut.push(Span::new(hole.to_ms, span.to_ms));
            }
        }
        remainder = cut;
    }
    remainder
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the span from `from_ms` to `to_ms` for terse assertions.
    fn s(from_ms: u64, to_ms: u64) -> Span {
        Span::new(from_ms, to_ms)
    }

    /// Checks that merging joins overlapping and touching spans and drops empty ones.
    #[test]
    fn merges_touching_and_overlapping_spans() {
        assert_eq!(
            merge_spans([s(10, 20), s(0, 5), s(5, 7), s(15, 30), s(40, 40)]),
            vec![s(0, 7), s(10, 30)]
        );
    }

    /// Checks clipping to a window and removal of spans outside it.
    #[test]
    fn clips_spans_to_a_window() {
        assert_eq!(
            clip_spans(&[s(0, 10), s(20, 30), s(40, 50)], 5, 25),
            vec![s(5, 10), s(20, 25)]
        );
    }

    /// Checks that holes split, trim and remove spans.
    #[test]
    fn subtracts_holes() {
        assert_eq!(
            subtract_spans([s(0, 100)], [s(10, 20), s(90, 120), s(50, 50)]),
            vec![s(0, 10), s(20, 90)]
        );
        assert_eq!(subtract_spans([s(0, 10)], [s(0, 10)]), vec![]);
    }
}
