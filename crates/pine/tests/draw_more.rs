// SPDX-License-Identifier: MIT
//! Coverage for the drawing natives the conformance `drawings` test does
//! not reach: the table cell setters and bulk operations, the point-based
//! setters and coordinate getters of labels, lines and boxes, the polyline
//! constructor's options, the linefill accessors and the `*.all()`
//! collections. Objects are created on the last bar and read back either
//! through plots or through the [`Drawings`](joseph_pine::Drawings)
//! snapshot.
//!
//! Colours are the v6 constants: `color.red` is `0xF23645FF`,
//! `color.white` `0xFFFFFFFF`, `color.blue` `0x2196F3FF`,
//! `color.green` `0x4CAF50FF` and `color.black` `0x363A45FF`.

mod common;

use common::{from_closes, h1};
use joseph_pine::{Bar, Inputs};

/// The eight hand-made bars every case runs on (the conformance closes).
fn bars() -> Vec<Bar> {
    from_closes(&[10.0, 12.0, 11.0, 13.0, 15.0, 14.0, 16.0, 18.0])
}

/// Runs `body` as a v6 indicator on [`bars`] and returns its plots.
fn plots(body: &str) -> Vec<Vec<f64>> {
    let src = format!("//@version=6\nindicator(\"case\")\n{body}");
    let script = common::compile(&src);
    let mut study = script.study(&Inputs::default());
    let out = study.run(&bars(), h1());
    if let Some(e) = study.error() {
        panic!("runtime error: {e}\n--- script ---\n{src}");
    }
    out.plots
}

/// Runs `body` to the last bar and returns the drawings it left.
fn draw(body: &str) -> std::sync::Arc<joseph_pine::Drawings> {
    let src = format!("//@version=6\nindicator(\"case\", overlay = true)\n{body}");
    let script = common::compile(&src);
    let mut instance = script.instance(&Inputs::default());
    instance.recompute(&bars(), h1(), false);
    assert!(instance.error().is_none(), "{:?}", instance.error());
    instance.drawings().expect("drawings").clone()
}

/// Asserts every plot holds its expected value on every bar, to 1e-9.
fn check(want: &[f64], got: &[Vec<f64>]) {
    assert_eq!(got.len(), want.len(), "plot count");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        for (b, v) in g.iter().enumerate() {
            assert!(
                (v - w).abs() <= 1e-9 * w.abs().max(1.0),
                "plot {i} bar {b}: got {v}, want {w}"
            );
        }
    }
}

/// The table setters and cell setters write what the snapshot shows.
#[test]
fn table_setters_and_cell_setters() {
    let d = draw(
        r#"if barstate.islast
    t = table.new(position.top_right, 2, 2, bgcolor = color.white)
    table.cell(t, 0, 0, "A", text_color = color.white)
    table.cell_set_text(t, 1, 1, "B")
    table.cell_set_text_color(t, 0, 1, color.red)
    table.cell_set_bgcolor(t, 1, 0, color.blue)
    table.cell_set_text_size(t, 0, 1, size.small)
    table.cell_set_text_halign(t, 0, 1, text.align_left)
    table.cell_set_text_valign(t, 0, 1, text.align_top)
    table.cell_set_width(t, 1, 0, 20.0)
    table.cell_set_height(t, 1, 0, 30.0)
    table.cell_set_tooltip(t, 1, 1, "tip")
    table.cell_set_text_font_family(t, 0, 0, font.family_monospace)
    table.cell_set_text_formatting(t, 0, 0, text.format_bold)
    table.merge_cells(t, 0, 0, 1, 0)
    table.set_bgcolor(t, color.black)
    table.set_frame_color(t, color.blue)
    table.set_border_color(t, color.green)
    table.set_position(t, position.bottom_left)
    table.set_frame_width(t, 3)
    table.set_border_width(t, 4)
    tsz = table.all.size()
    t2 = table.new(position.top_right, 1, 1)
    table.delete(t2)"#,
    );
    assert_eq!(d.tables.len(), 1, "the deleted table is gone");
    let t = &d.tables[0];
    assert_eq!(&*t.position, "bottom_left");
    assert_eq!((t.columns, t.rows), (2, 2));
    assert_eq!(t.bgcolor, 0x363A_45FF, "color.black");
    assert_eq!(t.frame_color, 0x2196_F3FF, "color.blue");
    assert_eq!(t.border_color, 0x4CAF_50FF, "color.green");
    assert_eq!((t.frame_width, t.border_width), (3.0, 4.0));
    assert_eq!(t.merged, [(0, 0, 1, 0)], "(col0, row0, col1, row1)");
    // Cell (0, 0): text set by `table.cell`, font and formatting by the
    // cell setters.
    assert_eq!(&*t.cells[0].text, "A");
    assert_eq!(t.cells[0].text_color, 0xFFFF_FFFF);
    assert_eq!(&*t.cells[0].text_font_family, "monospace");
    assert_eq!(&*t.cells[0].text_formatting, "bold");
    // Cell (1, 0): background, width and height.
    assert_eq!(t.cells[1].bgcolor, 0x2196_F3FF);
    assert_eq!((t.cells[1].width, t.cells[1].height), (20.0, 30.0));
    assert_eq!(&*t.cells[1].text, "");
    // Cell (0, 1): colour, size and alignment.
    assert_eq!(t.cells[2].text_color, 0xF236_45FF, "color.red");
    assert_eq!(&*t.cells[2].text_size, "small");
    assert_eq!(&*t.cells[2].text_halign, "left");
    assert_eq!(&*t.cells[2].text_valign, "top");
    // Cell (1, 1): text and tooltip.
    assert_eq!(&*t.cells[3].text, "B");
    assert_eq!(&*t.cells[3].tooltip, "tip");
}

/// `table.clear` resets the cells of its range to defaults.
#[test]
fn table_clear_resets_a_range() {
    let d = draw(
        r#"if barstate.islast
    t = table.new(position.top_right, 2, 2)
    table.cell(t, 0, 0, "A")
    table.cell(t, 1, 1, "B")
    table.clear(t, 0, 0, 0, 0)"#,
    );
    let t = &d.tables[0];
    assert_eq!(&*t.cells[0].text, "", "the cleared cell");
    assert_eq!(&*t.cells[3].text, "B", "the untouched cell");
}

/// The point setters and coordinate getters of labels, lines and boxes.
#[test]
fn point_setters_and_coordinate_getters() {
    let p = plots(
        r#"var label l = label.new(1, 10.0, "x")
var line ln = line.new(0, 1.0, 3, 4.0)
var box bx = box.new(1, 5.0, 3, 2.0)
label.set_point(l, chart.point.from_index(2, 20.0))
line.set_first_point(ln, chart.point.from_index(1, 2.0))
line.set_second_point(ln, chart.point.from_index(5, 6.0))
box.set_top_left_point(bx, chart.point.from_index(0, 6.0))
box.set_bottom_right_point(bx, chart.point.from_index(4, 1.0))
plot(label.get_x(l))
plot(label.get_y(l))
plot(str.length(label.get_text(l)))
plot(line.get_x1(ln))
plot(line.get_x2(ln))
plot(line.get_y1(ln))
plot(line.get_y2(ln))
plot(line.get_price(ln, 3))
plot(box.get_left(bx))
plot(box.get_right(bx))
plot(box.get_top(bx))
plot(box.get_bottom(bx))"#,
    );
    // The line now runs (1, 2) → (5, 6), so its price at x = 3 is 4; the
    // box spans (0, 6) → (4, 1).
    check(
        &[2.0, 20.0, 1.0, 1.0, 5.0, 2.0, 6.0, 4.0, 0.0, 4.0, 6.0, 1.0],
        &p,
    );
}

/// Copies survive their originals' deletion, and the polyline keeps its
/// options.
#[test]
fn copies_deletes_and_polylines() {
    let d = draw(
        r#"if barstate.islast
    l = label.new(1, 10.0, "x")
    label.delete(label.copy(l))
    ln = line.new(0, 1.0, 3, 4.0)
    line.delete(line.copy(ln))
    bx = box.new(1, 5.0, 3, 2.0)
    box.delete(box.copy(bx))
    pts = array.from(chart.point.from_index(0, 1.0), chart.point.from_index(1, 2.0))
    polyline.new(pts, curved = true, line_color = color.red, fill_color = color.blue, line_style = line.style_dashed, line_width = 2)
    polyline.delete(polyline.new(pts, closed = true))
    lsz = label.all.size()
    lnsz = line.all.size()
    bsz = box.all.size()
    psz = polyline.all.size()
    if lsz < 0 or lnsz < 0 or bsz < 0 or psz < 0
        label.new(0, 0.0, "never")"#,
    );
    assert_eq!(d.labels.len(), 1);
    assert_eq!(d.lines.len(), 1);
    assert_eq!(d.boxes.len(), 1);
    assert_eq!(d.polylines.len(), 1, "the deleted polyline is gone");
    let p = &d.polylines[0];
    assert_eq!(p.points, [(0, 1.0), (1, 2.0)]);
    assert!(p.curved);
    assert!(!p.closed);
    assert_eq!(p.line_color, 0xF236_45FF);
    assert_eq!(p.fill_color, 0x2196_F3FF);
    assert_eq!(&*p.line_style, "dashed");
    assert_eq!(p.line_width, 2.0);
}

/// A linefill resolves to its two lines and takes a new colour.
#[test]
fn linefill_accessors() {
    let d = draw(
        r#"if barstate.islast
    l1 = line.new(0, 1.0, 3, 4.0)
    l2 = line.new(1, 2.0, 4, 5.0)
    f = linefill.new(l1, l2, color.new(color.green, 80))
    linefill.set_color(f, color.red)
    linefill.get_line1(f)
    linefill.get_line2(f)
    fsz = linefill.all.size()
    if fsz < 0
        label.new(0, 0.0, "never")"#,
    );
    assert_eq!(d.linefills.len(), 1);
    let f = &d.linefills[0];
    assert_eq!(f.color, 0xF236_45FF, "color.red after set_color");
    assert_eq!(f.a.id, d.lines[0].id);
    assert_eq!(f.b.id, d.lines[1].id);
}
