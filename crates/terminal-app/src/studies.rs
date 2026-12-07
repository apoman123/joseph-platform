// SPDX-License-Identifier: MIT
//! Built-in indicators from `joseph-indicators` on the chart: the searchable
//! list of the registry and the series a chart draws for one study.

use crate::market::Candle;
use joseph_indicators::{
    Bar, Builtin, Category, Context, Params, Placement, PlotStyle, Rgba, Value, registry, run_batch,
};

/// How one plot is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlotKind {
    /// A connected line (lines, step lines and areas).
    Line,
    /// Columns from zero (histograms and columns).
    Columns,
    /// Isolated dots (circles).
    Dots,
}

/// One computed plot of a study.
#[derive(Clone, Debug, PartialEq)]
pub struct PlotSeries {
    /// Legend title.
    pub title: String,
    /// How it is drawn.
    pub kind: PlotKind,
    /// Default CSS color.
    pub color: String,
    /// Stroke width in CSS pixels.
    pub width: f64,
    /// One value per loaded bar; `NaN` when missing.
    pub values: Vec<f64>,
    /// Per-bar CSS color overrides (may be shorter than `values`).
    pub colors: Vec<Option<String>>,
    /// Drawing shift in bars; positive moves right.
    pub offset: i64,
}

/// A study as the chart draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct StudySeries {
    /// Key of the study on its workspace.
    pub key: u32,
    /// Registry ID.
    pub id: String,
    /// Legend title, such as `EMA 9`.
    pub title: String,
    /// Whether it shares the price pane.
    pub overlay: bool,
    /// Visible plots.
    pub plots: Vec<PlotSeries>,
    /// Reference levels with their CSS colors.
    pub levels: Vec<(f64, String)>,
}

/// Returns `color` as a CSS `rgba()` value.
pub fn css(color: Rgba) -> String {
    let [r, g, b, a] = color.0.to_be_bytes();
    format!("rgba({r},{g},{b},{:.3})", f64::from(a) / 255.0)
}

/// Returns the Indicators dialog group title of `category`.
pub fn category_title(category: Category) -> &'static str {
    match category {
        Category::MovingAverage => "Moving averages",
        Category::Bands => "Bands and channels",
        Category::Trend => "Trend",
        Category::Oscillator => "Oscillators",
        Category::Volatility => "Volatility",
        Category::Volume => "Volume",
    }
}

/// IDs of the studies rendered as their own chart (seasonality tables),
/// which this shell does not draw.
const OWN_CHART: [&str; 1] = ["seasonality"];

/// Returns whether `builtin` can be drawn on a chart: studies rendered as
/// their own chart are left out.
fn chartable(builtin: &Builtin) -> bool {
    !OWN_CHART.contains(&builtin.spec.id)
}

/// Returns the chartable built-ins matching `query`: every whitespace
/// separated word must occur in the name, short name or ID (ignoring
/// case). An empty query lists all, sorted by name.
pub fn search(query: &str) -> Vec<&'static Builtin> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    registry()
        .iter()
        .filter(|builtin| chartable(builtin))
        .filter(|builtin| {
            let haystack = format!(
                "{} {} {}",
                builtin.spec.name, builtin.spec.short_name, builtin.spec.id
            )
            .to_lowercase();
            words.iter().all(|word| haystack.contains(word.as_str()))
        })
        .collect()
}

/// Returns the legend title of `builtin` with its default inputs: the
/// short name followed by its numeric defaults, such as `BB 20 2`.
pub fn title(builtin: &Builtin) -> String {
    let mut parts = vec![builtin.spec.short_name.to_string()];
    for input in &builtin.spec.inputs {
        match &input.default {
            Value::Int(value) if input.id != "offset" => parts.push(value.to_string()),
            Value::Float(value) => parts.push(format!("{value}")),
            _ => {}
        }
    }
    parts.join(" ")
}

/// Converts loaded candles to indicator bars.
pub fn to_bars(candles: &[Candle]) -> Vec<Bar> {
    candles
        .iter()
        .map(|c| Bar::new(c.start_ms, c.open, c.high, c.low, c.close, c.volume))
        .collect()
}

/// Computes the study `id` with key `key` over `bars` of `interval_ms`
/// with default inputs. Fails with a message for an unknown or
/// unchartable ID.
pub fn compute(key: u32, id: &str, bars: &[Bar], interval_ms: i64) -> Result<StudySeries, String> {
    let builtin = joseph_indicators::by_id(id)
        .filter(|builtin| chartable(builtin))
        .ok_or_else(|| format!("unknown indicator {id}"))?;
    let context = Context {
        interval_ms,
        ..Context::default()
    };
    let params = Params::resolve(&builtin.spec, &[]).map_err(|err| err.to_string())?;
    let output = run_batch(builtin, &[], &context, bars).map_err(|err| err.to_string())?;
    let plots = builtin
        .spec
        .plots
        .iter()
        .zip(output.plots)
        .zip(output.colors)
        .filter(|((spec, _), _)| spec.visible)
        .filter_map(|((spec, values), colors)| {
            let kind = match spec.style {
                PlotStyle::Line | PlotStyle::StepLine | PlotStyle::Area => PlotKind::Line,
                PlotStyle::Histogram | PlotStyle::Columns => PlotKind::Columns,
                PlotStyle::Circles => PlotKind::Dots,
                PlotStyle::Shape | PlotStyle::Background => return None,
            };
            Some(PlotSeries {
                title: spec.title.to_string(),
                kind,
                color: css(spec.color),
                width: f64::from(spec.width.max(1)),
                values,
                colors: colors.into_iter().map(|c| c.map(css)).collect(),
                offset: spec.offset.resolve(&params),
            })
        })
        .collect();
    Ok(StudySeries {
        key,
        id: id.to_string(),
        title: title(builtin),
        overlay: builtin.spec.placement == Placement::Overlay,
        plots,
        levels: builtin
            .spec
            .levels
            .iter()
            .map(|level| (level.value, css(level.color)))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `n` rising bars an hour apart.
    fn bars(n: usize) -> Vec<Bar> {
        (0..n)
            .map(|i| {
                let close = 100.0 + (i as f64 * 0.7).sin() * 5.0 + i as f64 * 0.1;
                Bar::new(
                    i as i64 * 3_600_000,
                    close - 0.5,
                    close + 1.0,
                    close - 1.0,
                    close,
                    10.0,
                )
            })
            .collect()
    }

    /// Searching matches every word in names and IDs.
    #[test]
    fn searches_the_registry() {
        let all = search("");
        assert!(all.len() >= 100, "{}", all.len());
        assert!(all.iter().all(|b| b.spec.id != "seasonality"));
        let ema = search("exponential");
        assert!(ema.iter().any(|b| b.spec.id == "ema"));
        assert!(search("RSI").iter().any(|b| b.spec.id == "rsi"));
        assert!(
            search("moving average exponential")
                .iter()
                .any(|b| b.spec.id == "ema")
        );
        assert!(search("zzzz-none").is_empty());
    }

    /// An EMA overlays price with one line per bar; RSI gets a pane with levels.
    #[test]
    fn computes_series() {
        let input = bars(60);
        let ema = compute(1, "ema", &input, 3_600_000).unwrap();
        assert!(ema.overlay);
        assert_eq!(ema.plots[0].values.len(), 60);
        assert!(ema.plots[0].values[59].is_finite());
        assert!(ema.title.starts_with("EMA"));
        let rsi = compute(2, "rsi", &input, 3_600_000).unwrap();
        assert!(!rsi.overlay);
        assert!(!rsi.levels.is_empty());
        let macd = compute(3, "macd", &input, 3_600_000).unwrap();
        assert!(macd.plots.iter().any(|p| p.kind == PlotKind::Columns));
        assert!(compute(4, "nope", &input, 3_600_000).is_err());
    }

    /// Colors become CSS rgba values.
    #[test]
    fn css_colors() {
        assert_eq!(
            css(Rgba::rgb(255, 0, 16).with_alpha(0)),
            "rgba(255,0,16,0.000)"
        );
        assert_eq!(css(Rgba::rgb(1, 2, 3)), "rgba(1,2,3,1.000)");
    }
}
