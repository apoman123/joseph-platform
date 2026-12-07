// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Colours as Pine thinks of them: 0xRRGGBBAA plus transparency 0–100.
//!
//! Ported from OpenTern `crates/series/src/color.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: colours are plain
//! `u32` values in the 0xRRGGBBAA layout (Joseph's `Rgba` uses the same
//! layout), so the output model serializes them as numbers; only the
//! helpers the engine uses are kept, and every item is documented.

/// Returns the opaque colour 0xRRGGBB as 0xRRGGBBAA.
pub const fn hex(rgb: u32) -> u32 {
    (rgb << 8) | 0xFF
}

/// Returns `color` with Pine's transparency `transp`, 0 (opaque) to 100
/// (invisible), as `color.new(c, transp)` does.
pub const fn transp(color: u32, transp: u32) -> u32 {
    let t = if transp > 100 { 100 } else { transp };
    let a = ((100 - t) * 255 + 50) / 100;
    (color & 0xFFFF_FF00) | a
}

/// The default plot colour of TradingView's palette.
pub const DEFAULT_BLUE: u32 = hex(0x2962FF);

/// Tests colour conversions.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that Pine's transparency maps to the expected alpha byte.
    #[test]
    fn transparency_sets_alpha() {
        let c = transp(hex(0x7E57C2), 90);
        assert_eq!(c & 0xFF, 26);
        assert_eq!(c >> 8, 0x7E57C2);
    }
}
