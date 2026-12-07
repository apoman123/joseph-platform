// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Conformance tests of the type and qualifier checker: valid scripts
//! covering every language feature compile without errors, and each invalid
//! script fails with its error at the expected line and column.
//!
//! `survey_a_folder` (ignored) checks every `.pine` file under
//! `JOSEPH_PINE_CHECK_DIR` and prints each error and warning, to measure the
//! checker on a body of scripts known to compile on TradingView.

use joseph_pine::{Env, compile, diagnose};

/// Prefixes a v6 indicator declaration (the body starts on line 3).
fn v6(body: &str) -> String {
    format!("//@version=6\nindicator(\"T\")\n{body}")
}

/// Prefixes a v5 indicator declaration (the body starts on line 3).
fn v5(body: &str) -> String {
    format!("//@version=5\nindicator(\"T\")\n{body}")
}

/// Asserts `src` compiles with no checker errors.
#[track_caller]
fn valid(src: &str) {
    let d = diagnose(src, Env::default());
    assert!(d.errors.is_empty(), "{:#?}\n{src}", d.errors);
    if let Err(e) = compile(src, "t.pine", Env::default()) {
        panic!("{e}\n{src}");
    }
}

/// Asserts `src` fails to compile at `line`:`column` with a message
/// containing `text`.
#[track_caller]
fn invalid(src: &str, line: usize, column: usize, text: &str) {
    let e = compile(src, "t.pine", Env::default()).expect_err(src);
    assert_eq!((e.line, e.column), (line, column), "{e}\n{src}");
    assert!(e.message.contains(text), "{e}\n{src}");
}

/// Returns the warnings of `src` as (line, column, code, message).
fn warnings(src: &str) -> Vec<(usize, usize, Option<String>, String)> {
    let d = diagnose(src, Env::default());
    assert!(d.errors.is_empty(), "{:#?}\n{src}", d.errors);
    d.warnings
        .into_iter()
        .map(|w| (w.line, w.column, w.code, w.message))
        .collect()
}

// ------------------------------------------------------------------ valid

/// Fundamental types, literals, `na`, casts and declared types.
#[test]
fn fundamental_types_and_casts() {
    valid(&v6(r##"
int i = 1
float f = 1
float g = i + 0.5
bool b = bool(i)
string s = "a" + 'b' + str.tostring(i)
color c = #FF0000
color d = color.new(c, 50)
float x = na
y = float(na)
label l = na
l2 = label(na)
line ln = line(na)
int t = int(2.7)
float big = 6.02e23
plot(f + g + x + y + t + big)
plotchar(b, "B", "x")
"##));
}

/// The qualifier lattice: const < input < simple < series.
#[test]
fn qualifiers() {
    valid(&v6(r#"
const int LEN = 14
const string TITLE = "MA " + "fast"
simple int s = LEN
series float x = close
len = input.int(LEN, TITLE)
lenMax = math.max(2, len)
plot(ta.ema(close, lenMax), TITLE)
plot(ta.sma(close, bar_index % 10 + 1))
plot(close, offset = len)
plot(close, linewidth = input.int(2))
reqDays = syminfo.type == "crypto" ? 14 : 10
plot(request.security(syminfo.tickerid, "1D", close, calc_bars_count = reqDays))
"#));
}

/// `var`, `varip`, reassignment and compound assignment.
#[test]
fn declarations_and_assignments() {
    valid(&v6(r#"
var int count = 0
varip float ticks = 0.0
count += 1
ticks := ticks + 1
var string txt = ""
txt += "x"
var arr = array.new<float>()
arr := array.new<float>(3, 0)
float m = na
m := close > open ? close : na
[a, _, _] = ta.macd(close, 12, 26, 9)
plot(count + ticks + a + m + arr.size())
"#));
}

/// Operators, history references and display arithmetic.
#[test]
fn operators() {
    valid(&v6(r#"
x = close + 1
y = 5 / 2
z = 7 % 3
up = close > open and not (high < low) or close == open
s = "a" + "b"
same = s == "ab" and s != "c"
prev = close[1] + x[2]
n = na(close[1]) ? 0.0 : close[1]
c = up ? color.green : color.red
mask = display.all - display.status_line
plot(x + y + z + prev + n, color = c, display = mask)
plotshape(same, text = "s")
label.new(bar_index, high, "x", text_formatting = text.format_bold + text.format_italic)
"#));
}

/// `if`, `switch` (with and without a subject), as statements and values,
/// including tuples and the v6 `bool` rule.
#[test]
fn conditional_structures() {
    valid(&v6(r#"
mode = input.string("A", options = ["A", "B"])
float v = if close > open
    1.0
else if close < open
    -1
else
    0
[hi, lo] = if close > open
    [high, low]
else
    [low, high]
bool flag = if close > open
    true
w = switch mode
    "A" => 1
    "B" => 2
    => 3
style = switch mode
    "A" => plot.style_line
    => plot.style_circles
switch
    close > open => label.new(bar_index, high, "up")
    close < open => label.new(bar_index, low, "down")
if flag
    alert("flag")
plot(v + hi + lo + w, style = style)
"#));
}

/// `for`, `for…in` over arrays, matrices and maps, `while`, `break`,
/// `continue` and loops as values.
#[test]
fn loops() {
    valid(&v6(r#"
a = array.from(1.0, 2.0, 3.0)
m = matrix.new<int>(2, 2, 1)
mp = map.new<string, float>()
mp.put("k", 1.5)
float sum = 0.0
for i = 0 to a.size() - 1 by 1
    if i == 1
        continue
    sum += a.get(i)
for x in a
    sum += x
for [i, x] in a
    sum += i * x
for row in m
    sum += row.sum()
for [k, v] in mp
    sum += v + str.length(k)
int j = 0
while j < 3
    j += 1
    if j > 5
        break
last = for k = 1 to 3
    k * 2
plot(sum + j + last)
"#));
}

/// User functions: one-line and block bodies, defaults, typed and
/// qualified parameters, overloads, tuples and history.
#[test]
fn user_functions() {
    valid(&v6(r#"
double(x) => x * 2
avg(float a, float b = 0.0) =>
    s = a + b
    s / 2
ma(float src, simple int len) => ta.ema(src, len)
pick(int x) => x + 1
pick(string x) => str.length(x)
pair(src) => [src, src[1]]
change(src) => src - src[1]
[p, q] = pair(close)
plot(double(close) + avg(close) + avg(close, open) + ma(close, 10) + pick(1) + pick("ab") + p + q + change(close))
plot(double(1) + double(1.5))
"#));
}

/// User-defined types: fields with defaults, `new`, field access and
/// assignment, nested types, copies and collections of objects.
#[test]
fn user_defined_types() {
    valid(&v6(r#"
type Point
    int index
    float price = na
    string note = ""
type Pair
    Point a
    Point b
    array<float> values
var Point p = Point.new(bar_index, close)
q = Point.new(price = high, index = bar_index, note = "h")
pr = Pair.new(p, q, array.new<float>())
pr.a.price := low
pr.values.push(pr.b.price)
p.index += 1
c = p.copy()
var points = array.new<Point>()
points.push(c)
byName = map.new<string, Point>()
byName.put("p", p)
float lastPrice = points.size() > 0 ? points.last().price : na
plot(pr.a.price + q.price + lastPrice + byName.get("p").index)
"#));
}

/// Methods on user types, on collections and built-in method syntax.
#[test]
fn methods() {
    valid(&v6(r#"
type Counter
    int n = 0
method bump(Counter this, int by = 1) =>
    this.n += by
    this.n
method total(array<float> this) => this.sum()
c = Counter.new()
c.bump()
c.bump(2)
a = array.from(1.0, 2.0)
a.push(close)
t = a.total()
s = str.lower("Abc")
plot(c.n + t + str.length(s) + a.max() + bump(c))
"#));
}

/// Enums: members, `input.enum`, `switch` on a member, map keys and
/// `str.tostring`.
#[test]
fn enums() {
    valid(&v6(r#"
enum Side
    long = "Long"
    short = "Short"
Side side = input.enum(Side.long, "Side")
dir = switch side
    Side.long => 1
    Side.short => -1
m = map.new<Side, int>()
m.put(Side.short, 7)
plot(dir + m.get(Side.short) + str.length(str.tostring(side)) + (side == Side.long ? 1 : 0))
"#));
}

/// Collections with type templates and their generic functions.
#[test]
fn collections() {
    valid(&v6(r#"
array<int> ints = array.new<int>(0)
ints.push(3)
array.push(ints, 1)
ints.sort(order.descending)
float[] legacy = array.new_float(2, 1.5)
matrix<float> mf = matrix.new<float>(2, 2, 0.0)
mf.set(0, 0, close)
map<string, int> counts = map.new<string, int>()
counts.put("a", 1)
array<string> keys = counts.keys()
int first = ints.get(0)
float cell = mf.get(0, 0)
labels = array.new<label>()
plot(first + cell + legacy.avg() + keys.size() + labels.size() + ints.indexof(3))
"#));
}

/// Requests return the expression's type; tuples and lower timeframes.
#[test]
fn requests() {
    valid(&v6(r#"
[o, c] = request.security(syminfo.tickerid, "1D", [open, close])
float d = request.security(syminfo.tickerid, "1D", ta.sma(close, 5))
array<float> intrabar = request.security_lower_tf(syminfo.tickerid, "1", close)
rate = request.currency_rate("USD", "USD")
plot(o + c + d + intrabar.size() + rate)
"#));
}

/// Drawings, `chart.point` and their setters.
#[test]
fn drawings() {
    valid(&v6(r#"
var label lb = label.new(bar_index, high, "x", style = label.style_label_down, size = size.small)
lb.set_xy(bar_index, high)
chart.point pt = chart.point.from_index(bar_index, close)
ln = line.new(pt, chart.point.now(open), extend = extend.right)
ln.set_color(color.red)
bx = box.new(bar_index - 5, high, bar_index, low, border_color = color.blue)
var table tb = table.new(position.top_right, 2, 2)
if barstate.islast
    tb.cell(0, 0, str.tostring(close), text_color = color.white)
plot(pt.price + ln.get_x1() + bx.get_top() + label.all.size())
"#));
}

/// Inputs of every kind, plots, levels and fills.
#[test]
fn inputs_and_outputs() {
    valid(&v6(r#"
src = input.source(close, "Source")
len = input.int(14, "Length", minval = 1)
mult = input.float(2.0, "Mult", step = 0.5)
show = input.bool(true, "Show")
col = input.color(color.teal, "Colour")
tf = input.timeframe("D", "TF")
sym = input.symbol("AAPL", "Symbol")
txt = input.string("a", "Text", options = ["a", "b"])
start = input.time(timestamp("2024-01-01"), "Start")
start2 = input.time(timestamp(2024, 1, 2), "Start 2")
price = input.price(100, "Price")
sess = input.session("0930-1600", "Session")
p1 = plot(ta.sma(src, len), "MA", col, linewidth = len > 10 ? 2 : 1)
p2 = plot(ta.sma(src, len) * mult, display = show ? display.all : display.none)
h1 = hline(70, "Upper", linestyle = hline.style_dashed)
h2 = hline(30, "Lower")
fill(p1, p2, color.new(col, 80))
fill(h1, h2, color = color.new(color.gray, 90))
bgcolor(start > 0 and time > start2 ? color.new(color.blue, 90) : na)
plotchar(price > 0 and str.length(tf + sym + txt + sess) > 0, "c", "•")
"#));
}

/// `once`, multiline strings and libraries.
#[test]
fn newer_language_features() {
    valid(&v6(r#"
import TradingView/ta/9 as t
var int fired = 0
once close > open
    fired += 1
once
    fired += 10
string help = """Line one
    Line two"""
plot(fired + str.length(help) + t.ema2(close, 5))
"#));
}

/// Strategies: the declaration, orders and position variables.
#[test]
fn strategies() {
    valid(
        r#"//@version=6
strategy("S", overlay = true, initial_capital = 1000, default_qty_type = strategy.percent_of_equity, default_qty_value = 10, calc_on_every_history_tick = false)
if ta.crossover(ta.sma(close, 5), ta.sma(close, 20))
    strategy.entry("L", strategy.long)
if strategy.position_size > 0 and close < open
    strategy.close("L", comment = "out")
strategy.exit("X", "L", profit = 100, loss = 50)
plot(strategy.equity)
"#,
    );
}

/// v5 scripts keep v5's looser rules: numbers as conditions, `na` on bools,
/// mutable variables keeping their qualifier, `[]` on literals.
#[test]
fn v5_rules() {
    valid(&v5(r#"
if bar_index
    label.new(bar_index, high, "x")
bool up = close > open
var seriesLen = 1
seriesLen += 1
plot(ta.ema(close, seriesLen))
plot(na(up) ? 1 : 0)
plot(nz(up[1], true) ? 1 : 0)
plot(5[1])
plot(close, style = na)
"#));
}

// ----------------------------------------------------------------- invalid

/// v6 conditions must be `bool` (CE10101).
#[test]
fn conditions_must_be_bool() {
    invalid(
        &v6("if bar_index\n    label.new(bar_index, high, \"x\")"),
        3,
        4,
        "The condition of the \"if\" statement must evaluate to a \"bool\" value.",
    );
    invalid(
        &v6("x = switch\n    close => 1\n    => 2\nplot(x)"),
        4,
        5,
        "\"switch\" statement must evaluate",
    );
    invalid(
        &v6("plot(close ? 1 : 0)"),
        3,
        6,
        "Cannot call `operator ?:` with the argument `expr0 = close`",
    );
    invalid(&v6("b = 1 and true\nplot(b ? 1 : 0)"), 3, 5, "operator and");
    invalid(&v6("plot(not 1 ? 1 : 0)"), 3, 10, "operator not");
    invalid(
        &v6("i = 0\nwhile i\n    i += 1\nplot(i)"),
        4,
        7,
        "condition of `while`",
    );
}

/// v6 `bool` values are never `na`.
#[test]
fn bools_are_never_na() {
    invalid(
        &v6("bool b = na\nplot(b ? 1 : 0)"),
        3,
        10,
        "Cannot assign it an expression of type \"na\"",
    );
    invalid(
        &v6("up = close > open\nplot(na(up) ? 1 : 0)"),
        4,
        9,
        "Cannot call `na()` with the argument `x = up`",
    );
    invalid(
        &v6("plot(nz(close > open) ? 1 : 0)"),
        3,
        9,
        "Cannot call `nz()`",
    );
    invalid(
        &v6("plot(close, style = na)"),
        3,
        21,
        "\"input plot_style\" is expected",
    );
}

/// Arguments with a stronger qualifier than a parameter accepts.
#[test]
fn qualifier_errors() {
    invalid(
        &v6("series int len = input.int(10)\nplot(ta.ema(close, len))"),
        4,
        20,
        "Cannot call `ta.ema()` with the argument `length = len`. An argument of \"series int\" type was used but a \"simple int\" is expected.",
    );
    invalid(
        &v6("var len = 10\nlen += 1\nplot(ta.ema(close, len))"),
        5,
        20,
        "\"series int\" type was used but a \"simple int\"",
    );
    invalid(
        &v6("plot(close, offset = bar_index % 2)"),
        3,
        22,
        "Cannot call `plot()` with the argument `offset = bar_index % 2`. An argument of \"series int\" type was used but a \"simple int\" is expected.",
    );
    invalid(
        "//@version=6\nvar t = \"T \" + syminfo.ticker\nindicator(t)\nplot(close)",
        3,
        11,
        "\"simple string\" type was used but a \"const string\"",
    );
    invalid(
        &v6("const float c = close\nplot(c)"),
        3,
        17,
        "Variable \"c\" was declared with \"const float\" type. Cannot assign it an expression of type \"series float\".",
    );
    invalid(
        &v6("simple float r = math.random()\nplot(r)"),
        3,
        18,
        "\"simple float\"",
    );
    invalid(
        &v6("f(float src, simple int len) => ta.ema(src, len)\nplot(f(close, bar_index))"),
        4,
        15,
        "Cannot call `f()` with the argument `len = bar_index`",
    );
}

/// Arguments of the wrong type.
#[test]
fn type_errors() {
    invalid(
        &v6("plot(ta.sma(close, 10.0))"),
        3,
        20,
        "An argument of \"const float\" type was used but a \"series int\" is expected.",
    );
    invalid(
        &v6("plot(close > open)"),
        3,
        6,
        "\"series bool\" type was used",
    );
    invalid(
        &v6("s = \"a\" + 1\nplot(close)"),
        3,
        11,
        "Cannot call `operator +`",
    );
    invalid(&v6("plot(\"a\" > \"b\" ? 1 : 0)"), 3, 6, "operator >");
    invalid(
        &v6("int i = 0\ni := 1.5\nplot(i)"),
        4,
        6,
        "Cannot assign a value of the \"const float\" type to \"i\"",
    );
    invalid(
        &v6("x = close > open ? 1 : \"a\"\nplot(close)"),
        3,
        24,
        "operator ?:",
    );
    invalid(
        &v6("a = array.new<float>()\na.push(\"s\")\nplot(close)"),
        4,
        8,
        "Cannot call `array.push()` with the argument `value = \"s\"`",
    );
    invalid(
        &v6("a = array.new<float>(3, \"x\")\nplot(close)"),
        3,
        25,
        "initial_value",
    );
    invalid(
        &v6("array<int> a = array.new<string>()\nplot(close)"),
        3,
        16,
        "declared with \"array<int>\" type",
    );
    invalid(
        &v6("m = map.new<string, float>()\nm.put(1, close)\nplot(close)"),
        4,
        7,
        "`key = 1`",
    );
    invalid(
        &v6("for i = 0 to \"5\"\n    label.new(i, close)"),
        3,
        14,
        "loop bound",
    );
    invalid(&v6("x = -\"a\"\nplot(close)"), 3, 6, "operator -");
}

/// `na` rules: untyped `na`, comparisons with `na`, void values.
#[test]
fn na_and_void() {
    invalid(
        &v6("x = na\nplot(x)"),
        3,
        5,
        "Value with NA type cannot be assigned to a variable that was defined without type keyword",
    );
    invalid(
        &v6("plot(close == na ? 1 : 0)"),
        3,
        15,
        "Cannot compare a value to \"na\"",
    );
    invalid(
        &v6("x = alert(\"a\")\nplot(close)"),
        3,
        5,
        "Void expression cannot be assigned to a variable",
    );
}

/// v6 rejects `[]` on literals and on fields of user-defined types.
#[test]
fn history_reference_rules() {
    invalid(
        &v6("plot(5[1])"),
        3,
        6,
        "history-referencing operator [] can't be used on a literal value",
    );
    invalid(
        &v6("type P\n    float x\np = P.new(close)\nplot(p.x[1])"),
        6,
        6,
        "the field `p.x` directly",
    );
    invalid(&v6("plot(close[1.5])"), 3, 12, "operator []");
}

/// User-defined types, enums, tuples and functions used with the wrong types.
#[test]
fn user_type_errors() {
    invalid(
        &v6("type P\n    float x\np = P.new(\"a\")\nplot(p.x)"),
        5,
        11,
        "Cannot call `P.new()` with the argument `x = \"a\"`",
    );
    invalid(
        &v6("type P\n    float x\np = P.new(1)\np.x := \"s\"\nplot(close)"),
        6,
        8,
        "Cannot assign a value of the \"const string\" type to \"x\"",
    );
    invalid(
        &v6("enum A\n    x\nenum B\n    x\nplot(A.x == B.x ? 1 : 0)"),
        7,
        13,
        "\"const B\" type was used but a \"const A\" is expected",
    );
    invalid(
        &v6("f(int x) => x\nplot(f(\"s\"))"),
        4,
        8,
        "Cannot call `f()` with the argument `x = \"s\"`",
    );
    invalid(
        &v6("[a, b] = close\nplot(a)"),
        3,
        10,
        "A tuple declaration needs a tuple",
    );
    invalid(
        &v6("f() => [1, 2]\n[a, b, c] = f()\nplot(a)"),
        4,
        13,
        "returns 2 values, but 3 variables are declared",
    );
    invalid(
        &v6("x = close > open ? [1, 2] : [3, 4]\nplot(close)"),
        3,
        20,
        "can't return a tuple",
    );
    invalid(
        &v6("x = if close > open\n    1\nelse\n    \"a\"\nplot(close)"),
        6,
        5,
        "must return the same type",
    );
    invalid(
        &v6("const int X = 1\nX := 2\nplot(X)"),
        4,
        1,
        "Cannot modify the variable \"X\" declared with the \"const\" keyword.",
    );
    invalid(
        &v6("s = \"a\"\nx = switch s\n    1 => 1\n    => 2\nplot(x)"),
        5,
        5,
        "operator ==",
    );
}

/// Scopes: redeclaring in the same scope, and shadowing a built-in the
/// script already reads.
#[test]
fn scope_errors() {
    invalid(
        &v6("if close > open\n    a = 1\n    a = 2\nplot(close)"),
        5,
        5,
        "Variable \"a\" is already declared in this scope.",
    );
    invalid(
        &v6("x = close\nfloat close = open\nplot(close + x)"),
        4,
        1,
        "already uses the built-in variable \"close\"",
    );
}

/// A `once` block gives no value.
#[test]
fn once_gives_no_value() {
    invalid(
        &v6(
            "f() =>\n    once close > open\n        label.new(bar_index, high, \"x\")\nx = f()\nplot(close)",
        ),
        6,
        5,
        "Void expression cannot be assigned to a variable",
    );
}

/// Every error the checker finds is listed by `diagnose`, in source order.
#[test]
fn diagnose_lists_every_error() {
    let d = diagnose(
        &v6(
            "plot(ta.sma(close, 1.5))\nif close\n    label.new(bar_index, high, \"x\")\nx = na\nplot(close)",
        ),
        Env::default(),
    );
    let at: Vec<(usize, usize)> = d.errors.iter().map(|e| (e.line, e.column)).collect();
    assert_eq!(at, [(3, 20), (4, 4), (6, 5)], "{:#?}", d.errors);
    assert_eq!(d.errors[1].code.as_deref(), Some("CE10101"));
}

/// `diagnose` survives deep nesting and reports a syntax error alone.
#[test]
fn diagnose_survives_deep_nesting_and_syntax_errors() {
    let deep = format!("x = {}1{}\nplot(x)", "-(".repeat(400), ")".repeat(400));
    let d = diagnose(&v6(&deep), Env::default());
    assert!(d.errors.is_empty(), "{:#?}", d.errors);
    let d = diagnose(&v6("plot(close"), Env::default());
    assert_eq!(d.errors.len(), 1, "{:#?}", d.errors);
    assert_eq!(d.errors[0].code, None);
}

// ---------------------------------------------------------------- warnings

/// History-dependent calls in local scopes warn (CW10003), for built-ins
/// and user functions, in `if` blocks, ternaries, lazy `and`/`or` and loops.
#[test]
fn history_calls_in_local_scopes_warn() {
    let w = warnings(&v6(r#"
prev(src) => src[1]
float x = na
if close > open
    x := ta.sma(close, 10) + prev(close)
y = close > open ? ta.ema(close, 5) : na
z = close > open and ta.rising(close, 2)
for i = 0 to 2
    x += ta.rma(close, 3)
r = math.random()
if close > open
    r := math.random()
plot(x + y + r + (z ? 1 : 0))
"#));
    let cw: Vec<(usize, usize)> = w
        .iter()
        .filter(|w| w.2.as_deref() == Some("CW10003"))
        .map(|w| (w.0, w.1))
        .collect();
    assert_eq!(cw, [(7, 10), (7, 30), (8, 20), (9, 22), (11, 10)], "{w:#?}");
    assert!(w[0].3.starts_with(
        "The function \"ta.sma\" should be called on each calculation for consistency."
    ));
    assert!(w[1].3.contains("\"prev\""));
}

/// Shadowing a variable of an outer scope or a built-in warns.
#[test]
fn shadowing_warns() {
    let w = warnings(&v6(
        "a = 1\nif close > high\n    a = 2\nfloat hl2 = close\nplot(a + hl2)",
    ));
    assert_eq!(w.len(), 2, "{w:#?}");
    assert_eq!((w[0].0, w[0].1), (5, 5));
    assert!(
        w[0].3
            .starts_with("Shadowing variable \"a\" which exists in parent scope.")
    );
    assert_eq!((w[1].0, w[1].1), (6, 1));
    assert_eq!(w[1].3, "Shadowing built-in variable \"hl2\".");
}

/// Several titled inputs on one inline row warn (CW10026).
#[test]
fn inline_input_titles_warn() {
    let w = warnings(&v6(
        "a = input.int(1, \"A\", inline = \"r\")\nb = input.int(2, \"B\", inline = \"r\")\nc = input.int(3, \"\", inline = \"s\")\nd = input.int(4, \"D\", inline = \"s\")\nplot(a + b + c + d)",
    ));
    assert_eq!(w.len(), 1, "{w:#?}");
    assert_eq!((w[0].0, w[0].1, w[0].2.as_deref()), (4, 5, Some("CW10026")));
    assert!(w[0].3.contains("inline argument \"r\""));
}

/// Warnings reach the compiled script.
#[test]
fn scripts_keep_their_warnings() {
    let s = compile(
        &v6("float x = na\nif close > open\n    x := ta.sma(close, 5)\nplot(x)"),
        "t",
        Env::default(),
    )
    .expect("valid");
    assert_eq!(s.warnings().len(), 1);
    assert_eq!(s.warnings()[0].code.as_deref(), Some("CW10003"));
}

// ------------------------------------------------------------------ survey

/// Surveys a folder of scripts (`JOSEPH_PINE_CHECK_DIR`).
#[test]
#[ignore = "needs JOSEPH_PINE_CHECK_DIR"]
fn survey_a_folder() {
    let Ok(dir) = std::env::var("JOSEPH_PINE_CHECK_DIR") else {
        return;
    };
    let mut files: Vec<_> = walk(std::path::Path::new(&dir));
    files.sort();
    let (mut bad, mut total) = (0, 0);
    for f in files {
        let Ok(src) = std::fs::read_to_string(&f) else {
            continue;
        };
        total += 1;
        let d = diagnose(&src, Env::default());
        if !d.errors.is_empty() {
            bad += 1;
        }
        for e in &d.errors {
            println!(
                "ERROR {}:{}:{} {}",
                f.display(),
                e.line,
                e.column,
                e.message
            );
        }
        for w in &d.warnings {
            println!("WARN {}:{}:{} {}", f.display(), w.line, w.column, w.message);
        }
    }
    println!("{bad} of {total} scripts have errors");
}

/// Lists the `.pine` files under `dir`.
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "pine") {
            out.push(p);
        }
    }
    out
}
