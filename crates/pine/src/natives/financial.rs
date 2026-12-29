// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `request.financial`: steps the host-prefetched period history by the
//! current bar's time. The compile-time registry validation lives in
//! `crate::financial`; this native only reads points the host loaded
//! and picks the last one whose effective (publication) time is at or
//! before the bar, so a later period never leaks onto an earlier bar.
//! No series, an `na` symbol argument, or an unknown symbol reads `na`
//! (with `ignore_invalid_symbol = true` an unknown symbol also reads
//! `na` instead of erroring — both paths stay `na` here, since the host
//! simply has no points for symbols it could not serve).

use super::*;
use crate::financial;

/// Implements `request.financial(symbol, financial_id, period, gaps?,
/// ignore_invalid_symbol?, currency?)`.
pub(crate) fn financial(g: &mut G, a: &[V], _st: &mut Option<Ta>) -> R {
    let Some(symbol) = arg(a, 0).as_str() else {
        return Ok(V::Na);
    };
    let Some(financial_id) = arg(a, 1).as_str() else {
        return Ok(V::Na);
    };
    let Some(period) = arg(a, 2).as_str() else {
        return Ok(V::Na);
    };
    // `gaps` (barmerge.gaps_*) is accepted for signature parity: period
    // history carries forward across chart gaps exactly like the
    // gaps_off default, because the stepped value is a step function
    // of bar time, not of bar presence.
    let Some(bar) = g.bars.get(0) else {
        return Ok(V::Na);
    };
    let Some(points) = g.env.host.financial(symbol, financial_id, period) else {
        return Ok(V::Na);
    };
    Ok(match financial::value_at(&points, bar.time) {
        Some(value) if value.is_finite() => V::Float(value),
        _ => V::Na,
    })
}
