// SPDX-License-Identifier: AGPL-3.0-only
//! Study-backed tools: AVWAP, volume profiles and the regression trend.
//!
//! These drawings hold only anchors. Their values are indicator
//! computations: the drawing names the computation ([`StudyRef`]: a
//! built-in script id and its inputs derived from the anchors), the host
//! runs it (today the market engine's `/v1/indicators/series`, as the
//! Terminal's first-party anchored VWAP and regression channel do) and
//! passes the result back as a [`StudyOutput`] for geometry and
//! hit-testing. Nothing is computed here.
//!
//! `builtin:anchored_vwap` and `builtin:regression_channel` exist in the
//! market engine. `builtin:volume_profile` does not yet; until it does, the
//! volume-profile tools draw their range only.

use rust_decimal::Decimal;

use crate::drawing::Drawing;
use crate::tool::Tool;

/// One input value of a study request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudyInput {
    /// An integer, such as a UTC millisecond time.
    Int(i64),
    /// An exact decimal.
    Decimal(Decimal),
    /// A choice.
    Text(&'static str),
}

/// The computation a study-backed drawing needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StudyRef {
    /// The built-in script id.
    pub script_id: &'static str,
    /// Its inputs, by input name.
    pub inputs: Vec<(&'static str, StudyInput)>,
}

/// The anchored VWAP script.
pub const ANCHORED_VWAP_SCRIPT: &str = "builtin:anchored_vwap";

/// The regression channel script.
pub const REGRESSION_CHANNEL_SCRIPT: &str = "builtin:regression_channel";

/// The volume profile script (not shipped by the market engine yet).
pub const VOLUME_PROFILE_SCRIPT: &str = "builtin:volume_profile";

/// Rows of a volume profile, as TradingView's default.
pub const PROFILE_ROWS: i64 = 24;

/// Value area share in percent, as TradingView's default.
pub const VALUE_AREA_PERCENT: i64 = 70;

/// Returns the computation `drawing` needs, or `None` for tools that draw
/// from their anchors alone. Ranges are ordered (earlier anchor first);
/// `end_ms` 0 means "to the last bar".
pub fn study_ref(drawing: &Drawing) -> Option<StudyRef> {
    let times: Vec<i64> = drawing.anchors.iter().map(|a| a.time_ms).collect();
    let first = *times.first()?;
    let (start, end) = match times.get(1) {
        Some(&second) => (first.min(second), first.max(second)),
        None => (first, 0),
    };
    let (script_id, inputs) = match drawing.tool {
        Tool::AnchoredVwap => (
            ANCHORED_VWAP_SCRIPT,
            vec![
                ("anchor", StudyInput::Text("time")),
                ("anchor_ms", StudyInput::Int(first)),
            ],
        ),
        Tool::RegressionTrend => (
            REGRESSION_CHANNEL_SCRIPT,
            vec![
                ("anchor_ms", StudyInput::Int(start)),
                ("end_ms", StudyInput::Int(end)),
                (
                    "deviations",
                    StudyInput::Decimal(drawing.settings.deviation()),
                ),
            ],
        ),
        Tool::FixedRangeVolumeProfile | Tool::AnchoredVolumeProfile => (
            VOLUME_PROFILE_SCRIPT,
            vec![
                ("anchor_ms", StudyInput::Int(start)),
                (
                    "end_ms",
                    StudyInput::Int(if drawing.tool == Tool::AnchoredVolumeProfile {
                        0
                    } else {
                        end
                    }),
                ),
                ("rows", StudyInput::Int(PROFILE_ROWS)),
                ("value_area", StudyInput::Int(VALUE_AREA_PERCENT)),
            ],
        ),
        _ => return None,
    };
    Some(StudyRef { script_id, inputs })
}

/// One row of a volume profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProfileRow {
    /// Bottom price of the row.
    pub low: f64,
    /// Top price of the row.
    pub high: f64,
    /// Volume of up bars in the row.
    pub up_volume: f64,
    /// Volume of down bars in the row.
    pub down_volume: f64,
}

/// A computed study result, in display floats.
#[derive(Clone, Debug, PartialEq)]
pub enum StudyOutput {
    /// A line of `(time_ms, price)` points (the anchored VWAP).
    Line(Vec<(i64, f64)>),
    /// A regression fit between two bar times.
    Regression {
        /// Time of the first bar of the fit.
        start_ms: i64,
        /// Time of the last bar of the fit.
        end_ms: i64,
        /// The fitted price at `start_ms`.
        start_price: f64,
        /// The fitted price at `end_ms`.
        end_price: f64,
        /// Price distance of the outer lines (deviations × standard
        /// deviation).
        offset: f64,
    },
    /// A volume profile over a time range.
    Profile {
        /// Start of the range.
        start_ms: i64,
        /// End of the range.
        end_ms: i64,
        /// Rows, lowest price first.
        rows: Vec<ProfileRow>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anchor::Anchor;
    use crate::drawing::ObjectId;

    /// Returns a drawing of `tool` with anchors at `times`.
    fn drawing(tool: Tool, times: &[i64]) -> Drawing {
        let anchors = times
            .iter()
            .map(|&t| Anchor::new(t, Decimal::ONE))
            .collect();
        Drawing::new(ObjectId::from("s"), tool, anchors, "mock:perp:BTCUSD", 0).unwrap()
    }

    /// Study tools reference their computation with anchor-derived inputs.
    #[test]
    fn references() {
        let vwap = study_ref(&drawing(Tool::AnchoredVwap, &[5])).unwrap();
        assert_eq!(vwap.script_id, ANCHORED_VWAP_SCRIPT);
        assert!(vwap.inputs.contains(&("anchor_ms", StudyInput::Int(5))));
        let regression = study_ref(&drawing(Tool::RegressionTrend, &[9, 3])).unwrap();
        assert_eq!(regression.inputs[0], ("anchor_ms", StudyInput::Int(3)));
        assert_eq!(regression.inputs[1], ("end_ms", StudyInput::Int(9)));
        assert_eq!(
            regression.inputs[2],
            ("deviations", StudyInput::Decimal(Decimal::TWO))
        );
        let fixed = study_ref(&drawing(Tool::FixedRangeVolumeProfile, &[1, 2])).unwrap();
        assert_eq!(fixed.inputs[1], ("end_ms", StudyInput::Int(2)));
        let anchored = study_ref(&drawing(Tool::AnchoredVolumeProfile, &[1])).unwrap();
        assert_eq!(anchored.inputs[1], ("end_ms", StudyInput::Int(0)));
        assert_eq!(study_ref(&drawing(Tool::TrendLine, &[1, 2])), None);
    }
}
