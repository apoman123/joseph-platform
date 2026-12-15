// SPDX-License-Identifier: MIT
//! The spec constructors and the parameter validation: `Rgba`, the input
//! and plot helpers (`color`, `flag`, `offset`, `int`, `length`, `float`,
//! `source`, `symbol`, `choice`, `line`, `histogram`, `level`), the
//! combinators (`in_group`, `shifted_by`, `hidden`), `PlotOffset::resolve`
//! and `Params::resolve`'s accept/reject rules with the accessors and the
//! error messages.

use joseph_indicators::spec::{
    Category, Format, InputKind, InputSpec, Placement, PlotOffset, PlotSpec, PlotStyle, Rgba, Spec,
    palette,
};
use joseph_indicators::{IndicatorError, Params, Value};

/// Returns a spec declaring exactly `inputs`.
fn test_spec(inputs: Vec<InputSpec>) -> Spec {
    Spec {
        id: "test",
        name: "Test",
        short_name: "T",
        category: Category::Trend,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs,
        plots: Vec::new(),
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// The colour maths and the shared palette.
#[test]
fn rgba_and_palette() {
    let c = Rgba::rgb(0x29, 0x62, 0xff);
    assert_eq!(c, Rgba(0x2962_FFFF));
    assert_eq!(c.with_alpha(0x80), Rgba(0x2962_FF80));
    assert_eq!(c.with_alpha(255), c, "opaque again");
    assert_eq!(palette::BLUE, Rgba::rgb(0x29, 0x62, 0xff));
    assert_eq!(palette::RED, Rgba::rgb(0xf2, 0x36, 0x45));
}

/// The input helpers build the declared kind and default.
#[test]
fn input_helpers() {
    let c = joseph_indicators::spec::color("c", "C", Rgba::rgb(1, 2, 3));
    assert_eq!(c.kind, InputKind::Color);
    assert_eq!(c.default, Value::Color(0x0102_03FF));
    assert_eq!(c.group, None);

    let f = joseph_indicators::spec::flag("f", "F", true).in_group("General");
    assert_eq!(f.kind, InputKind::Bool);
    assert_eq!(f.default, Value::Bool(true));
    assert_eq!(f.group, Some("General"));

    let o = joseph_indicators::spec::offset();
    assert_eq!(o.id, "offset");
    assert_eq!(
        o.kind,
        InputKind::Int {
            min: -500,
            max: 500
        }
    );
    assert_eq!(o.default, Value::Int(0));

    let i = joseph_indicators::spec::int("len", "Length", 5, 1, 10);
    assert_eq!(i.kind, InputKind::Int { min: 1, max: 10 });
    let l = joseph_indicators::spec::length(14);
    assert_eq!((l.id, l.default), ("length", Value::Int(14)));

    let fl = joseph_indicators::spec::float("m", "M", 1.5, 0.0, 10.0, 0.5);
    assert_eq!(
        fl.kind,
        InputKind::Float {
            min: 0.0,
            max: 10.0,
            step: 0.5
        }
    );

    let s = joseph_indicators::spec::source("close");
    assert_eq!((s.id, s.kind), ("source", InputKind::Source));
    assert_eq!(s.default, Value::Text("close".into()));

    let sym = joseph_indicators::spec::symbol("sym", "Symbol", "AAPL");
    assert_eq!(sym.kind, InputKind::Symbol);
    assert_eq!(sym.default, Value::Text("AAPL".into()));

    let ch = joseph_indicators::spec::choice("ch", "Ch", "a", &["a", "b"]);
    assert_eq!(ch.kind, InputKind::Choice(&["a", "b"]));
    assert_eq!(ch.default, Value::Text("a".into()));
}

/// The plot and level helpers, and the plot combinators.
#[test]
fn plot_helpers() {
    let l = joseph_indicators::spec::line("p", "P", palette::BLUE);
    assert_eq!(l.style, PlotStyle::Line);
    assert_eq!(
        (l.color, l.width, l.visible, l.offset),
        (palette::BLUE, 1, true, PlotOffset::None)
    );
    let h = joseph_indicators::spec::histogram("h", "H", palette::RED);
    assert_eq!(h.style, PlotStyle::Histogram);
    assert_eq!(h.color, palette::RED);
    let lv = joseph_indicators::spec::level("zero", 0.0, palette::GRAY);
    assert_eq!(lv.value, 0.0);
    assert_eq!(lv.style, joseph_indicators::LineStyle::Dashed);

    let shifted: PlotSpec = l.shifted_by("len").hidden();
    assert!(!shifted.visible);
    assert_eq!(shifted.offset, PlotOffset::Input("len"));
    assert_eq!(PlotOffset::Input("len").input(), Some("len"));
    assert_eq!(
        PlotOffset::Linear {
            input: "len",
            factor: -1,
            add: 2
        }
        .input(),
        Some("len")
    );
    assert_eq!(PlotOffset::None.input(), None);
    assert_eq!(PlotOffset::Fixed(3).input(), None);
}

/// `PlotOffset::resolve` reads the params.
#[test]
fn plot_offset_resolve() {
    let spec = test_spec(vec![joseph_indicators::spec::int(
        "len", "Length", 3, 1, 100,
    )]);
    let p = Params::resolve(&spec, &[]).expect("defaults resolve");
    assert_eq!(PlotOffset::None.resolve(&p), 0);
    assert_eq!(PlotOffset::Fixed(4).resolve(&p), 4);
    assert_eq!(PlotOffset::Input("len").resolve(&p), 3);
    assert_eq!(
        PlotOffset::Linear {
            input: "len",
            factor: -1,
            add: 2
        }
        .resolve(&p),
        -1
    );
}

/// The accessors read back what `resolve` accepted.
#[test]
fn params_accessors() {
    let spec = test_spec(vec![
        joseph_indicators::spec::int("len", "Length", 5, 1, 10),
        joseph_indicators::spec::float("mult", "Mult", 1.5, 0.0, 10.0, 0.5),
        joseph_indicators::spec::flag("on", "On", false),
        joseph_indicators::spec::color("c", "C", palette::BLUE),
        joseph_indicators::spec::source("close"),
        joseph_indicators::spec::symbol("sym", "Symbol", "AAPL"),
        joseph_indicators::spec::choice("ch", "Ch", "a", &["a", "b"]),
    ]);
    let p = Params::resolve(
        &spec,
        &[
            ("len", Value::Int(7)),
            // An integer widens to a float input.
            ("mult", Value::Int(2)),
            ("on", Value::Bool(true)),
            ("ch", Value::Text("b".into())),
        ],
    )
    .expect("the overrides fit");
    assert_eq!(p.int("len"), 7);
    assert_eq!(p.len("len"), 7);
    assert_eq!(p.float("mult"), 2.0);
    assert!(p.bool("on"));
    assert_eq!(p.color("c"), palette::BLUE);
    assert_eq!(p.text("ch"), "b");
    assert_eq!(p.text("sym"), "AAPL");
    assert_eq!(
        p.source("source"),
        joseph_indicators::PriceSource::from_name("close").expect("close")
    );
    // A float input reads its default when untouched.
    let q = Params::resolve(&spec, &[]).expect("defaults");
    assert_eq!(q.float("mult"), 1.5);
    assert!(!q.bool("on"));
}

/// `resolve` rejects unknown ids, wrong types, out-of-range numbers,
/// unlisted choices, empty symbols and unknown sources — with a message
/// naming the input.
#[test]
fn params_resolve_rejects() {
    let spec = test_spec(vec![
        joseph_indicators::spec::int("len", "Length", 5, 1, 10),
        joseph_indicators::spec::float("mult", "Mult", 1.5, 0.0, 10.0, 0.5),
        joseph_indicators::spec::symbol("sym", "Symbol", "AAPL"),
        joseph_indicators::spec::choice("ch", "Ch", "a", &["a", "b"]),
        joseph_indicators::spec::source("close"),
    ]);
    let cases: &[((&str, Value), &str)] = &[
        (("nope", Value::Int(1)), "unknown input `nope`"),
        (
            ("len", Value::Bool(true)),
            "input `len`: has the wrong type",
        ),
        (
            ("len", Value::Int(0)),
            "input `len`: must be between 1 and 10",
        ),
        (
            ("len", Value::Int(11)),
            "input `len`: must be between 1 and 10",
        ),
        (
            ("mult", Value::Float(11.0)),
            "input `mult`: must be between 0 and 10",
        ),
        (
            ("mult", Value::Text("x".into())),
            "input `mult`: has the wrong type",
        ),
        (
            ("sym", Value::Text("  ".into())),
            "input `sym`: must name a symbol",
        ),
        (
            ("ch", Value::Text("z".into())),
            "input `ch`: is not one of the listed options",
        ),
        (
            ("source", Value::Text("mid".into())),
            "input `source`: is not a known price source",
        ),
    ];
    for ((id, value), message) in cases {
        let err = Params::resolve(&spec, &[(id, value.clone())])
            .expect_err(&format!("{id} must be refused"));
        assert_eq!(&err.to_string(), message, "for {id} = {value:?}");
        assert!(matches!(
            err,
            IndicatorError::UnknownInput(_) | IndicatorError::InvalidInput { .. }
        ));
    }
    assert_eq!(
        IndicatorError::UnknownIndicator("nope".into()).to_string(),
        "unknown indicator `nope`"
    );
}
