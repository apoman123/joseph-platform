// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Compiles and runs generic Pine studies through the host the Market
//! services share: the declaration and input schema, every output kind
//! mapped onto `ScriptResult`, alerts, logs, `request.security` with its
//! second pass, tenant libraries, errors and the timeout.

use joseph_pine_host::{CompileRequest, RunRequest, compile, run};
use serde_json::{Value, json};

/// A DEMO perpetual's contract instrument.
fn instrument() -> Value {
    json!({
        "instrument_id": "mock:perp:BTCUSD",
        "key": {"venue": "mock", "market_type": "perp", "venue_market_id": "BTCUSD",
                "canonical_base": "BTC", "quote": "USD", "settlement": "USD"},
        "display_symbol": "BTCUSD", "tick_size": "0.5", "lot_size": "0.001",
        "contract_multiplier": "1", "asset_class": "CRYPTO", "calendar": "24x7",
    })
}

/// Returns `n` five-minute bar records from a deterministic walk; the last
/// is forming when `forming` is set.
fn bars(n: usize, forming: bool) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let base = 100.0 + (i as f64 * 0.7).sin() * 5.0 + i as f64 * 0.05;
            let time = 1_700_000_000_000_i64 + i as i64 * 300_000;
            json!({
                "time_ms": time, "end_ms": time + 300_000,
                "is_final": !(forming && i + 1 == n),
                "open": base, "high": base + 1.5, "low": base - 1.25,
                "close": base + 0.5, "volume": 10.0 + i as f64,
            })
        })
        .collect()
}

/// Returns a run bundle of `source` with `kind` on 60 bars.
fn bundle(source: &str, kind: &str) -> RunRequest {
    serde_json::from_value(json!({
        "source": source, "script_id": "study", "kind": kind,
        "instrument": instrument(), "timeframe": "5m", "bars": bars(60, false),
    }))
    .expect("bundle")
}

/// A study using every plot-like output and every drawing.
const STUDY: &str = r#"//@version=6
indicator("Outputs", overlay=true, precision=3)
length = input.int(5, "Length", minval=1, maxval=50, group="Main", tooltip="Bars", inline="a")
mult = input.float(1.5, "Multiplier", step=0.5)
show = input.bool(true, "Show shapes", confirm=true)
mode = input.string("fast", "Mode", options=["fast", "slow"])
tint = input.color(color.new(color.blue, 30), "Tint")
src = input.source(close, "Source")
sym = input.symbol("mock:perp:ETHUSD", "Symbol")
tf = input.timeframe("60", "Higher timeframe")
sess = input.session("0930-1600", "Session")
start = input.time(timestamp("2023-11-14T00:00:00"), "Start")
level = input.price(100, "Level")
notes = input.text_area("hello", "Notes")
enum Side
    up = "Up"
    down = "Down"
side = input.enum(Side.up, "Side")
basis = ta.sma(src, length)
p1 = plot(basis, "Basis", color=close > open ? color.green : color.red, linewidth=2)
p2 = plot(basis + mult, "Upper", style=plot.style_stepline, display=display.data_window)
fill(p1, p2, color=color.new(color.gray, 80), title="Band")
h1 = hline(105, "High", color=color.orange, linestyle=hline.style_dotted)
h2 = hline(95, "Low")
fill(h1, h2, color=color.new(color.purple, 90))
plotshape(show and ta.crossover(close, basis), "Cross", shape.triangleup, location.belowbar, color.green, text="x")
plotchar(close > open, "Up", "▲", location.abovebar, color.teal, size=size.tiny)
plotarrow(close - open, "Arrow")
plotcandle(open, high, low, close, "Candle", color=color.yellow, wickcolor=color.white)
plotbar(open, high, low, close, "Bars", color=color.gray)
bgcolor(close > basis ? color.new(color.green, 90) : na)
barcolor(close < open ? color.red : na)
if barstate.islast
    label.new(bar_index, high, "last", style=label.style_label_down, textcolor=color.white, tooltip="tip")
    line.new(bar_index - 10, low, bar_index + 2, high, color=color.aqua, style=line.style_dashed, extend=extend.right)
    b = box.new(bar_index - 5, high, bar_index, low, border_color=color.red, bgcolor=color.new(color.red, 80), text="box")
    t = table.new(position.top_right, 2, 2, bgcolor=color.black)
    table.cell(t, 0, 0, "A", text_color=color.white)
    table.cell(t, 1, 1, "B", bgcolor=color.blue, tooltip="cell")
    polyline.new(array.from(chart.point.from_index(bar_index - 3, low), chart.point.from_index(bar_index, high)), curved=true)
    l1 = line.new(bar_index - 4, low, bar_index, low)
    l2 = line.new(bar_index - 4, high, bar_index, high)
    linefill.new(l1, l2, color.new(color.green, 70))
alertcondition(ta.crossover(close, basis), "Cross up", "Close crossed {{ticker}}")
if ta.crossunder(close, basis)
    alert("down " + str.tostring(close), alert.freq_once_per_bar_close)
if barstate.islast
    log.info("last close {0}", close)
"#;

/// Reports the declaration with a typed schema for every input kind.
#[test]
fn declares_roles_and_inputs() {
    let report = compile(&CompileRequest {
        source: STUDY.into(),
        script_id: "study".into(),
        kind: Some("indicator".into()),
        ..CompileRequest::default()
    });
    assert_eq!(report["valid"], true, "{report}");
    let declaration = &report["declaration"];
    assert_eq!(declaration["kind"], "indicator");
    assert_eq!(declaration["version"], 6);
    assert_eq!(declaration["overlay"], true);
    assert_eq!(declaration["precision"], 3);
    let types: Vec<&str> = declaration["inputs"]
        .as_array()
        .expect("inputs")
        .iter()
        .map(|pair| pair[1]["type"].as_str().expect("type"))
        .collect();
    assert_eq!(
        types,
        [
            "int",
            "float",
            "bool",
            "string",
            "color",
            "source",
            "symbol",
            "timeframe",
            "session",
            "time",
            "price",
            "text_area",
            "enum"
        ]
    );
    let length = &declaration["inputs"][0][1];
    assert_eq!(length["minimum"], 1.0);
    assert_eq!(length["maximum"], 50.0);
    assert_eq!(length["group"], "Main");
    assert_eq!(length["inline"], "a");
    assert_eq!(length["tooltip"], "Bars");
    assert_eq!(declaration["inputs"][2][1]["confirm"], true);
    assert_eq!(
        declaration["inputs"][3][1]["options"],
        json!(["fast", "slow"])
    );
    assert_eq!(
        declaration["inputs"][9][1]["default"],
        1_699_920_000_000_i64
    );
    assert_eq!(
        declaration["inputs"][12][1]["options"],
        json!(["Up", "Down"])
    );
    assert_eq!(
        declaration["alertconditions"],
        json!([{"title": "Cross up", "message": "Close crossed {{ticker}}"}])
    );
    let strategy = compile(&CompileRequest {
        source: "//@version=6\nstrategy(\"S\")\nplot(close)\n".into(),
        kind: Some("indicator".into()),
        ..CompileRequest::default()
    });
    assert_eq!(strategy["valid"], false);
    assert_eq!(strategy["diagnostics"][0]["line"], 2);
    assert_eq!(strategy["diagnostics"][0]["code"], "PineDeclaration");
}

/// Reports a syntax error at its line and column.
#[test]
fn reports_errors_with_place() {
    let report = compile(&CompileRequest {
        source: "//@version=6\nindicator(\"x\")\nx = (close +\nplot(x)\n".into(),
        ..CompileRequest::default()
    });
    assert_eq!(report["valid"], false);
    let diagnostic = &report["diagnostics"][0];
    assert_eq!(diagnostic["severity"], "error");
    assert!(
        diagnostic["line"].as_u64().expect("line") >= 3,
        "{diagnostic}"
    );
    assert!(diagnostic["column"].as_u64().expect("column") >= 1);
}

/// Maps every output kind onto the result contract.
#[test]
fn maps_every_output() {
    let outcome = run(&bundle(STUDY, "indicator"));
    assert!(outcome["error"].is_null(), "{}", outcome["error"]);
    let result = &outcome["result"];
    let names: Vec<&str> = result["plots"]
        .as_array()
        .expect("plots")
        .iter()
        .map(|p| p["name"].as_str().expect("name"))
        .collect();
    assert!(names.starts_with(&["Basis", "Upper", "Cross", "Up", "Arrow up", "Arrow down"]));
    assert!(names.contains(&"Candle close"));
    let styles = &result["plot_styles"];
    assert_eq!(styles["Basis"]["style"], "line");
    assert_eq!(styles["Basis"]["width"], 2);
    assert_eq!(styles["Upper"]["pine_style"], "stepline");
    assert_eq!(styles["Upper"]["display"], "data_window");
    assert_eq!(styles["Upper"]["display_flags"], json!(["data_window"]));
    assert_eq!(styles["Cross"]["shape"]["pine_shape"], "triangleup");
    assert_eq!(styles["Candle high"]["role"], "high");
    assert_eq!(result["pine"]["precision"], 3);
    let kinds = |key: &str| -> Vec<String> {
        let mut kinds: Vec<String> = result[key]
            .as_array()
            .expect("visuals")
            .iter()
            .map(|v| v["kind"].as_str().expect("kind").to_owned())
            .collect();
        kinds.sort();
        kinds.dedup();
        kinds
    };
    assert_eq!(
        kinds("visuals"),
        [
            "box", "fill", "hline", "label", "line", "linefill", "polyline", "table"
        ]
    );
    assert_eq!(
        kinds("bar_visuals"),
        ["bar", "barcolor", "bgcolor", "candle", "shape"]
    );
    let label = result["visuals"]
        .as_array()
        .expect("visuals")
        .iter()
        .find(|v| v["kind"] == "label")
        .expect("label");
    assert_eq!(label["data"]["style"], "label_down");
    assert_eq!(label["data"]["tooltip"], "tip");
    let table = result["visuals"]
        .as_array()
        .expect("visuals")
        .iter()
        .find(|v| v["kind"] == "table")
        .expect("table");
    assert_eq!(table["data"]["rows"], json!([["A", ""], ["", "B"]]));
    assert_eq!(table["data"]["cells"][1]["tooltip"], "cell");
    let logs = result["pine"]["logs"].as_array().expect("logs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0]["level"], "info");
    for alert in result["alerts"].as_array().expect("alerts") {
        assert!(matches!(
            alert["source"].as_str(),
            Some("alert" | "alertcondition")
        ));
        if alert["source"] == "alertcondition" {
            assert_eq!(alert["message"], "Close crossed BTCUSD");
        }
    }
    let again = run(&bundle(STUDY, "indicator"));
    assert_eq!(outcome, again, "runs are deterministic");
}

/// Decides a filter on the last bar from its first alertcondition, or its
/// first plot.
#[test]
fn filters_on_the_last_bar() {
    let plotted = run(&bundle(
        "//@version=6\nindicator(\"F\")\nplot(close > 0 ? 1 : 0)\n",
        "filter",
    ));
    assert_eq!(plotted["result"]["matched"], true);
    let never = run(&bundle(
        "//@version=6\nindicator(\"F\")\nalertcondition(close < 0, \"Never\")\nplot(1)\n",
        "filter",
    ));
    assert_eq!(never["result"]["matched"], false);
}

/// Lists series it could not read, and reads them on the second pass.
#[test]
fn requests_other_series() {
    let source = "//@version=6\nindicator(\"R\")\nsym = input.symbol(\"mock:perp:ETHUSD\")\n\
                  plot(request.security(sym, \"15\", close), \"Other\")\n";
    let first = run(&bundle(source, "indicator"));
    let wanted = first["wanted"].as_array().expect("wanted");
    assert_eq!(wanted.len(), 1, "{first}");
    assert_eq!(wanted[0]["instrument_id"], "mock:perp:ETHUSD");
    assert_eq!(wanted[0]["tf"], "15m");
    let mut second = bundle(source, "indicator");
    second.series = vec![
        serde_json::from_value(json!({
            "symbol": wanted[0]["symbol"], "timeframe": wanted[0]["timeframe"],
            "bars": bars(30, false),
        }))
        .expect("series"),
    ];
    let outcome = run(&second);
    assert!(outcome["wanted"].as_array().expect("wanted").is_empty());
    let values = outcome["result"]["plots"][0]["points"]
        .as_array()
        .expect("points");
    assert!(values.iter().any(|p| p["value"].is_number()));
}

/// Imports a tenant library by path.
#[test]
fn imports_tenant_libraries() {
    let library = "//@version=6\nlibrary(\"Utils\")\nexport double(float x) => x * 2\n";
    let lib = compile(&CompileRequest {
        source: library.into(),
        kind: Some("library".into()),
        ..CompileRequest::default()
    });
    assert_eq!(lib["declaration"]["kind"], "library");
    let mut request = bundle(
        "//@version=6\nindicator(\"L\")\nimport me/utils/2 as u\nplot(u.double(close))\n",
        "indicator",
    );
    request
        .libraries
        .insert("me/utils/2".into(), library.into());
    let outcome = run(&request);
    assert!(outcome["error"].is_null(), "{}", outcome["error"]);
    request.libraries.clear();
    let missing = run(&request);
    assert!(
        missing["error"]["diagnostics"][0]["line"].as_u64() == Some(3),
        "{missing}"
    );
}

/// Stops on a runtime error with its place and the logs so far, and at the
/// timeout.
#[test]
fn stops_on_errors_and_time() {
    let failing = run(&bundle(
        "//@version=6\nindicator(\"E\")\nlog.warning(\"before\")\nif bar_index == 10\n    runtime.error(\"boom\")\nplot(close)\n",
        "indicator",
    ));
    let error = &failing["error"];
    assert!(error["message"].as_str().expect("message").contains("boom"));
    assert_eq!(error["diagnostics"][0]["line"], 5);
    assert_eq!(error["diagnostics"][0]["code"], "PineRuntimeError");
    assert!(
        !error["console"]["lines"]
            .as_array()
            .expect("lines")
            .is_empty()
    );
    let mut slow = bundle(
        "//@version=6\nindicator(\"T\")\nvar x = 0.0\nfor i = 0 to 100000\n    x += math.sin(i)\nplot(x)\n",
        "indicator",
    );
    slow.timeout_ms = Some(50);
    let stopped = run(&slow);
    assert!(
        stopped["error"]["message"]
            .as_str()
            .expect("message")
            .starts_with("TimeoutError"),
        "{stopped}"
    );
}

/// Runs a Pine strategy and returns its Strategy Report, equity and
/// metrics, with order-fill alerts mapped as alerts.
#[test]
fn runs_strategies_with_their_report() {
    let source = "//@version=6\nstrategy(\"Cross\", overlay=true, initial_capital=1000)\n\
                  fast = ta.sma(close, 3)\nslow = ta.sma(close, 8)\n\
                  if ta.crossover(fast, slow)\n    strategy.entry(\"L\", strategy.long, alert_message=\"long\")\n\
                  if ta.crossunder(fast, slow)\n    strategy.close(\"L\")\nplot(fast)\n";
    let outcome = run(&bundle(source, "strategy"));
    assert!(outcome["error"].is_null(), "{}", outcome["error"]);
    let result = &outcome["result"];
    let report = &result["pine"]["strategy"];
    assert!(
        report["report"]["all"]["total_trades"]
            .as_u64()
            .expect("trades")
            > 0
    );
    assert_eq!(result["metrics"]["initial_capital"], 1000.0);
    assert_eq!(result["metrics"]["initial_equity"], 1000.0);
    assert_eq!(
        &result["strategy"], report,
        "every strategy carries the Strategy Report at the top level"
    );
    let fills = result["fills"].as_array().expect("fills");
    assert_eq!(
        fills.len(),
        report["fills"].as_array().expect("report fills").len()
    );
    assert!(fills.iter().any(|fill| fill["effect"] == "exit"));
    let trades = result["trades"].as_array().expect("trades");
    assert!(trades.iter().any(|trade| trade["pnl"].is_number()));
    assert_eq!(
        result["metrics"]["trade_count"],
        report["report"]["all"]["total_trades"]
            .as_f64()
            .expect("count")
    );
    assert_eq!(
        result["equity_curve"].as_array().expect("equity").len(),
        60,
        "one equity point per bar"
    );
    assert!(
        result["alerts"]
            .as_array()
            .expect("alerts")
            .iter()
            .any(|a| a["source"] == "order_fill"),
        "{}",
        result["alerts"]
    );
}

/// Queues a strategy's market orders of the last bar as pending orders for
/// activations, applies run property overrides and keeps `alert()`'s own
/// frequency.
#[test]
fn queues_last_bar_orders_and_overrides_properties() {
    let source = "//@version=6\nstrategy(\"Last\", initial_capital=1000)\n\
                  if bar_index == 40\n    strategy.entry(\"L\", strategy.long, qty=3)\n\
                  if bar_index == last_bar_index\n    strategy.close(\"L\", comment=\"flat\")\n\
                  if bar_index == 50\n    alert(\"half\", alert.freq_all)\n\
                  plot(close)\n";
    let mut request = bundle(source, "strategy");
    let outcome = run(&request);
    assert!(outcome["error"].is_null(), "{}", outcome["error"]);
    let result = &outcome["result"];
    assert_eq!(result["position_size"], 3.0, "{}", result["orders"]);
    let orders = result["orders"].as_array().expect("orders");
    assert_eq!(orders.len(), 1, "{orders:?}");
    assert_eq!(orders[0]["action"], "close");
    assert_eq!(orders[0]["comment"], "flat");
    assert_eq!(orders[0]["status"], "pending");
    assert_eq!(orders[0]["time_ms"], result["equity_curve"][59]["time_ms"]);
    let alert = result["alerts"]
        .as_array()
        .expect("alerts")
        .iter()
        .find(|a| a["source"] == "alert")
        .expect("alert() event");
    assert_eq!(alert["freq"], "all");
    assert_eq!(result["metrics"]["initial_capital"], 1000.0);
    request.strategy_properties =
        Some(serde_json::from_value(json!({"initial_capital": 2500})).expect("map"));
    let overridden = run(&request);
    assert_eq!(overridden["result"]["metrics"]["initial_capital"], 2500.0);
    let indicator = run(&bundle(
        "//@version=6\nindicator(\"A\")\nif bar_index == 5\n    alert(\"x\")\n\
         alertcondition(bar_index == 6, \"Six\")\nplot(close)\n",
        "indicator",
    ));
    let alerts = indicator["result"]["alerts"].as_array().expect("alerts");
    assert_eq!(alerts[0]["freq"], "once_per_bar");
    assert!(alerts[1].get("freq").is_none(), "{alerts:?}");
}

/// Lists the value plots and the Pine Screener plots of a script in the
/// compile report: those whose `display` includes `display.pine_screener`
/// (the default), by their result series names.
#[test]
fn lists_the_pine_screener_plots() {
    let source = r#"//@version=6
indicator("Screened")
r = ta.rsi(close, 14)
plot(r, "RSI")
plot(ta.sma(r, 5), "RSI MA", display = display.data_window + display.pine_screener)
plot(close, "Close", display = display.all - display.pine_screener)
bgcolor(r > 50 ? color.new(color.green, 90) : na)
alertcondition(ta.crossover(r, 50), "RSI up", "RSI crossed 50")
"#;
    let report = compile(&CompileRequest {
        source: source.into(),
        script_id: "screened".into(),
        kind: Some("indicator".into()),
        libraries: Default::default(),
        instrument: None,
    });
    assert_eq!(report["valid"], true, "{report}");
    assert_eq!(report["series_plots"], json!(["RSI", "RSI MA", "Close"]));
    assert_eq!(report["screener_plots"], json!(["RSI", "RSI MA"]));
    let reply = run(&bundle(source, "indicator"));
    let names: Vec<&str> = reply["result"]["plots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|plot| plot["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["RSI", "RSI MA", "Close"]);
}
