// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Golden vectors recorded from the Python adapters and `ib_async`
//! (`tools/execution_broker_goldens.py`): capabilities, gates and
//! refusals, the pure IBKR and SinoPac mappings, and the TWS wire protocol
//! in both directions, byte for byte.

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};

use joseph_execution_brokers::base::{self, BrokerAdapter};
use joseph_execution_brokers::capabilities;
use joseph_execution_brokers::catalog::{self, BrokerSettings};
use joseph_execution_brokers::ibkr::mapping;
use joseph_execution_brokers::ibkr::model::{LogEntry, OrderStatus, Trade};
use joseph_execution_brokers::ibkr::session::{ReqKey, Session, qualified};
use joseph_execution_brokers::ibkr::wire::{self, Contract, Order, Py};
use joseph_execution_brokers::pyfloat;
use joseph_execution_brokers::sinopac::mapping as sj;
use joseph_execution_core::ports::{VenueFill, VenueOrderState};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use support::{golden, request_from};

/// Returns the JSON of an optional venue state as the generator writes it.
fn state_json(state: Option<&VenueOrderState>) -> Value {
    match state {
        None => Value::Null,
        Some(s) => json!({
            "client_order_id": s.client_order_id,
            "exchange_order_id": s.exchange_order_id,
            "status": s.status.as_str(),
            "filled_base": {"decimal": s.filled_base.to_string()},
            "reason": s.reason,
            "ts_ms": s.ts_ms,
        }),
    }
}

/// Returns the JSON of a venue fill as the generator writes it.
fn fill_json(fill: &VenueFill) -> Value {
    json!({
        "client_order_id": fill.client_order_id,
        "exchange_fill_id": fill.exchange_fill_id,
        "fee": {"decimal": fill.fee.to_string()},
        "fee_asset": fill.fee_asset,
        "liquidity": fill.liquidity,
        "price": {"decimal": fill.price.to_string()},
        "quantity_base": {"decimal": fill.quantity_base.to_string()},
        "ts_ms": fill.ts_ms,
    })
}

/// Compares decimals given as `{"decimal": text}` by value.
fn same_decimal(expected: &Value, actual: Decimal) -> bool {
    expected["decimal"].as_str().and_then(|t| {
        t.parse::<Decimal>()
            .ok()
            .or_else(|| Decimal::from_scientific(t).ok())
    }) == Some(actual)
}

/// Compares two JSON values, decimals by value.
fn same(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) if e.contains_key("decimal") => {
            let parse = |v: &Value| {
                v["decimal"].as_str().and_then(|t| {
                    t.parse::<Decimal>()
                        .ok()
                        .or_else(|| Decimal::from_scientific(t).ok())
                })
            };
            parse(expected) == parse(actual)
        }
        (Value::Object(e), Value::Object(a)) => {
            e.len() == a.len() && e.iter().all(|(k, v)| a.get(k).is_some_and(|w| same(v, w)))
        }
        (Value::Array(e), Value::Array(a)) => {
            e.len() == a.len() && e.iter().zip(a).all(|(v, w)| same(v, w))
        }
        _ => expected == actual,
    }
}

/// Checks the documented capabilities of every broker.
#[test]
fn capabilities_match_python() {
    let g = golden();
    let caps = &g["capabilities"];
    for case in caps["ibkr"].as_array().unwrap() {
        let short = case["short_selling"].as_bool().unwrap();
        let sim = case["simulation"].as_bool().unwrap();
        assert_eq!(capabilities::ibkr(short, sim).to_contract(), case["caps"]);
    }
    for case in caps["sinopac"].as_array().unwrap() {
        let sim = case["simulation"].as_bool().unwrap();
        assert_eq!(capabilities::sinopac(sim).to_contract(), case["caps"]);
    }
    assert_eq!(capabilities::cathay().to_contract(), caps["cathay"]);
    assert_eq!(
        capabilities::CATHAY_AWAITING_SDK,
        caps["cathay_awaiting_sdk"]
    );
    assert_eq!(catalog::LIVE_OFF, caps["live_off"]);
    for case in caps["gate_reasons"].as_array().unwrap() {
        let reason = catalog::gate_reason(
            case["live"].as_bool().unwrap(),
            case["enabled"].as_bool().unwrap(),
            "JOSEPH_X_ENABLED",
        );
        assert_eq!(json!(reason), case["reason"]);
    }
}

/// Checks that the gated catalog refuses with Python's codes and messages
/// and reports Python's capabilities, without connecting anywhere.
#[test]
fn gated_refusals_match_python() {
    let g = golden();
    let caps = &g["capabilities"];
    let adapters = catalog::build_with(
        false,
        &BrokerSettings {
            ibkr_enabled: true,
            sinopac_enabled: true,
            ..BrokerSettings::default()
        },
        support::market(),
        support::clock(),
        Arc::new(|_: &str| None),
        Arc::new(support::NoLauncher),
    );
    let mut unconfigured_settings = BrokerSettings {
        sinopac_enabled: true,
        ..BrokerSettings::default()
    };
    unconfigured_settings.sinopac_api_key = None;
    let unconfigured = catalog::build_with(
        true,
        &unconfigured_settings,
        support::market(),
        support::clock(),
        Arc::new(|_: &str| None),
        Arc::new(support::NoLauncher),
    );
    let mut all: Vec<(String, Arc<dyn BrokerAdapter>)> = adapters.into_iter().collect();
    all.push((
        "sinopac_unconfigured".to_owned(),
        Arc::clone(&unconfigured["sinopac"]),
    ));
    for (name, adapter) in all {
        let error = adapter.cancel_order("acct", "x").unwrap_err();
        let expected = &caps["refusals"][&name];
        assert_eq!(error.code.as_str(), expected["code"], "{name}");
        assert_eq!(error.message, expected["message"], "{name}");
        assert!(error.is_unavailable());
        let reported = adapter.capabilities("acct").unwrap().to_contract();
        assert_eq!(reported, caps["gated_capabilities"][&name], "{name}");
    }
}

/// Checks client-id decoding and masking.
#[test]
fn client_ids_match_python() {
    for case in golden()["client_ids"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(
            json!(base::is_joseph_client_id(text)),
            case["joseph"],
            "{text}"
        );
        assert_eq!(
            json!(base::client_order_ms(text)),
            case["created_ms"],
            "{text}"
        );
        assert_eq!(json!(base::mask(text)), case["mask"], "{text}");
    }
}

/// Returns the JSON of IBKR order fields as the generator writes them.
fn ib_fields_json(fields: &[(&str, Py)]) -> Value {
    let mut object = serde_json::Map::new();
    for (name, value) in fields {
        let json_value = match value {
            Py::Int(v) => json!(v),
            Py::Bool(v) => json!(v),
            Py::Str(v) => json!(v),
            Py::Dec(v) => json!({"decimal": v.to_string()}),
            Py::None => Value::Null,
            other => json!(other.to_field()),
        };
        object.insert((*name).to_owned(), json_value);
    }
    Value::Object(object)
}

/// Checks the IBKR order fields, contracts, symbols and fill ids.
#[test]
fn ibkr_mappings_match_python() {
    let g = golden();
    let ib = &g["ibkr"];
    for case in ib["order_fields"].as_array().unwrap() {
        let request = request_from(&case["request"]);
        match mapping::order_fields(&request, "DU1234567") {
            Ok(fields) => {
                let actual = ib_fields_json(&fields);
                assert_eq!(actual, case["result"]["ok"], "{case}");
                // Plain decimals print exactly as Python's str(Decimal).
                for (name, value) in &fields {
                    if let Py::Dec(d) = value {
                        assert_eq!(
                            json!(d.to_string()),
                            case["result"]["ok"][*name]["decimal"],
                            "{name}"
                        );
                    }
                }
            }
            Err(error) => {
                assert_eq!(
                    error.code.as_str(),
                    case["result"]["error"]["code"],
                    "{case}"
                );
                assert_eq!(error.message, case["result"]["error"]["message"], "{case}");
            }
        }
    }
    for case in ib["primary_exchange"].as_array().unwrap() {
        let result =
            mapping::primary_exchange(case["listing"].as_str(), case["venue"].as_str().unwrap());
        match result {
            Ok(code) => assert_eq!(json!(code), case["result"]["ok"], "{case}"),
            Err(error) => {
                assert_eq!(error.code.as_str(), case["result"]["error"]["code"]);
                assert_eq!(error.message, case["result"]["error"]["message"]);
            }
        }
    }
    for case in ib["symbols"].as_array().unwrap() {
        let symbol = case["joseph"].as_str().unwrap();
        assert_eq!(json!(mapping::ib_symbol(symbol)), case["ib"]);
        assert_eq!(
            json!(mapping::joseph_symbol(&mapping::ib_symbol(symbol))),
            case["back"]
        );
    }
    for case in ib["fill_ids"].as_array().unwrap() {
        assert_eq!(
            json!(mapping::fill_id(case["exec_id"].as_str().unwrap())),
            case["fill_id"]
        );
    }
    for case in ib["masks"].as_array().unwrap() {
        let known: Vec<&str> = case["known"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            json!(mapping::mask_accounts(
                case["text"].as_str().unwrap(),
                known
            )),
            case["masked"],
            "{case}"
        );
    }
}

/// Builds the trade of a venue-state case.
fn trade_of(case: &Value) -> Trade {
    let mut order = Order::default();
    order.set("orderId", Py::Int(case["order_id"].as_i64().unwrap_or(12)));
    order.set(
        "permId",
        Py::Int(case["perm_id"].as_i64().unwrap_or(900_001)),
    );
    order.set(
        "orderRef",
        Py::Str("j0193f0a0b1c2777777777777777777".to_owned()),
    );
    let filled = pyfloat::parse(case["filled"]["float"].as_str().unwrap()).unwrap();
    let status = case["status"].as_str().unwrap().to_owned();
    let log = case["log"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|e| LogEntry {
                    status: e[2].as_str().unwrap_or(&status).to_owned(),
                    message: e[1].as_str().unwrap().to_owned(),
                    error_code: e[0].as_i64().unwrap(),
                })
                .collect()
        })
        .unwrap_or_default();
    Trade {
        contract: Contract::stock("AAPL", ""),
        order,
        status: OrderStatus {
            status,
            filled,
            ..OrderStatus::default()
        },
        fills: Vec::new(),
        log,
    }
}

/// Checks IBKR statuses, venue states and fills.
#[test]
fn ibkr_states_and_fills_match_python() {
    let g = golden();
    for vector in g["ibkr"]["venue_states"].as_array().unwrap() {
        let case = &vector["case"];
        let trade = trade_of(case);
        let code = case["error_code"].as_i64().unwrap_or(0);
        let state = mapping::venue_state(&trade, 1_795_000_000_000, code, ["DU1234567"]);
        let refused = mapping::refused(&trade);
        assert_eq!(Some(refused), vector["refused"].as_bool(), "{vector}");
        if refused {
            assert_eq!(
                mapping::status_before_refusal(&trade),
                vector["status_before_refusal"].as_str().unwrap(),
                "{vector}"
            );
        }
        assert!(
            same(&vector["state"], &state_json(state.as_ref())),
            "{vector} vs {state:?}"
        );
    }
    for vector in g["ibkr"]["venue_fills"].as_array().unwrap() {
        let float = |key: &str| pyfloat::parse(vector[key].as_str().unwrap()).unwrap();
        let reported = vector["reported"].as_bool().unwrap();
        let fill = joseph_execution_brokers::ibkr::model::Fill {
            contract: Contract::stock("AAPL", ""),
            execution: wire::Execution {
                exec_id: "0000e0d5.65f1a2b3.01.01".to_owned(),
                time_text: String::new(),
                acct_number: String::new(),
                exchange: String::new(),
                side: String::new(),
                shares: float("shares"),
                price: float("price"),
                perm_id: 0,
                client_id: 0,
                order_id: 0,
                liquidation: 0,
                cum_qty: 0.0,
                avg_price: 0.0,
                order_ref: "j0193f0a0b1c2777777777777777777".to_owned(),
                ev_rule: String::new(),
                ev_multiplier: 0.0,
                model_code: String::new(),
                last_liquidity: vector["last_liquidity"].as_i64().unwrap(),
                pending_price_revision: false,
            },
            commission: wire::CommissionReport {
                exec_id: if reported {
                    "0000e0d5.65f1a2b3.01.01".to_owned()
                } else {
                    String::new()
                },
                commission: float("commission"),
                currency: vector["currency"].as_str().unwrap().to_owned(),
                ..wire::CommissionReport::default()
            },
            time_ms: vector["time_ms"].as_i64().unwrap(),
        };
        let mapped = mapping::venue_fill(&fill);
        assert!(
            same(&vector["fill"], &fill_json(&mapped)),
            "{vector} vs {mapped:?}"
        );
    }
}

/// A writer that records what a session sends.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Vec<u8>>>>);

impl Write for Recorder {
    /// Records one framed message per write.
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().push(buf.to_vec());
        Ok(buf.len())
    }

    /// Does nothing.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Recorder {
    /// Returns the hex of the last message.
    fn last_hex(&self) -> String {
        hex(self.0.lock().unwrap().last().unwrap())
    }
}

/// Returns `bytes` as lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Returns the fields of template `name`.
fn template(server: &Value, name: &str) -> Vec<String> {
    server["templates"][name]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

/// Returns a ready session at `version` recording what it sends.
fn ready_session(version: i64) -> (Session, Recorder) {
    let mut session = Session::new(17);
    let recorder = Recorder::default();
    session.attach(1, Box::new(recorder.clone()), None);
    session.handle(&[version.to_string(), "20260105 09:00:00 EST".to_owned()]);
    session.handle(&["9".to_owned(), "1".to_owned(), "100".to_owned()]);
    session.handle(&["15".to_owned(), "1".to_owned(), "DU1234567".to_owned()]);
    assert!(session.is_ready());
    (session, recorder)
}

/// Returns the protocol fields of `contract` as the generator writes them.
fn contract_json(c: &Contract) -> Value {
    json!({
        "secType": c.sec_type,
        "conId": c.con_id,
        "symbol": c.symbol,
        "lastTradeDateOrContractMonth": c.last_trade_date,
        "strike": pyfloat::repr(c.strike),
        "right": c.right,
        "multiplier": c.multiplier,
        "exchange": c.exchange,
        "primaryExchange": c.primary_exchange,
        "currency": c.currency,
        "localSymbol": c.local_symbol,
        "tradingClass": c.trading_class,
    })
}

/// Checks every request the adapter sends against `ib_async`'s bytes.
#[test]
fn requests_match_ib_async_bytes() {
    let g = golden();
    for (version, vectors) in g["wire"].as_object().unwrap() {
        let version: i64 = version.parse().unwrap();
        let requests = &vectors["requests"];
        let expect = |name: &str, bytes: Vec<u8>| {
            assert_eq!(hex(&bytes), requests[name], "{name} @ {version}")
        };
        expect("start_api", wire::start_api(17));
        expect("req_auto_open_orders", wire::req_auto_open_orders(true));
        expect("req_positions", wire::req_positions());
        expect("req_open_orders", wire::req_open_orders());
        expect("req_all_open_orders", wire::req_all_open_orders());
        expect("req_completed_orders_api", wire::req_completed_orders(true));
        expect(
            "req_completed_orders_all",
            wire::req_completed_orders(false),
        );
        expect("req_executions_7", wire::req_executions(7));
        expect("req_account_summary_100", wire::req_account_summary(100));
        expect(
            "req_contract_details_8",
            wire::req_contract_details(version, 8, &Contract::stock("AAPL", "NASDAQ")),
        );
        expect(
            "req_contract_details_by_con_id_9",
            wire::req_contract_details(
                version,
                9,
                &Contract {
                    con_id: 265_598,
                    ..Contract::default()
                },
            ),
        );
        expect("cancel_order_12", wire::cancel_order(version, 12));
        for case in requests["place_orders"].as_array().unwrap() {
            let request = request_from(&case["request"]);
            let fields = mapping::order_fields(&request, "DU1234567").unwrap();
            let c = &case["contract"];
            let contract = Contract {
                sec_type: "STK".into(),
                con_id: c["conId"].as_i64().unwrap(),
                symbol: "AAPL".into(),
                exchange: "SMART".into(),
                primary_exchange: "NASDAQ".into(),
                currency: "USD".into(),
                local_symbol: "AAPL".into(),
                trading_class: "NMS".into(),
                ..Contract::default()
            };
            let order_id = case["order_id"].as_i64().unwrap();
            let mut order = Order::from_fields(&fields);
            let placed = wire::place_order(version, order_id, &contract, &mut order).unwrap();
            assert_eq!(hex(&placed), case["place"], "place @ {version}");
            order.set("clientId", Py::Int(17));
            order.set("orderId", Py::Int(order_id));
            order.set("lmtPrice", mapping::plain(Decimal::from(189)));
            order.set("totalQuantity", Py::Int(20));
            let modified = wire::place_order(version, order_id, &contract, &mut order).unwrap();
            assert_eq!(hex(&modified), case["modify_189_20"], "modify @ {version}");
        }
    }
}

/// Checks that recorded server messages decode as `ib_async` decodes them,
/// and that modifying a decoded order sends `ib_async`'s bytes.
#[test]
fn server_messages_decode_like_ib_async() {
    let g = golden();
    for (version, vectors) in g["wire"].as_object().unwrap() {
        let version: i64 = version.parse().unwrap();
        let server = &vectors["server"];
        let (mut session, recorder) = ready_session(version);
        session.handle(&template(server, "open_order"));
        session.handle(&template(server, "order_status"));
        let trade = session.trade_list()[0].clone();
        let (contract, order) = {
            let t = trade.lock().unwrap();
            let open = &server["open_order"];
            assert_eq!(json!(t.status.status), open["status"]);
            assert_eq!(json!(t.order.int("orderId")), open["order_id"]);
            assert_eq!(json!(t.order.int("permId")), open["perm_id"]);
            assert_eq!(json!(t.order.text("orderRef")), open["order_ref"]);
            assert_eq!(json!(t.order.text("account")), open["account"]);
            assert_eq!(contract_json(&t.contract), open["contract"]);
            (t.contract.clone(), t.order.clone())
        };
        session.place_order(&contract, order).unwrap();
        assert_eq!(
            recorder.last_hex(),
            server["open_order"]["modify_unchanged"],
            "@ {version}"
        );
        session.handle(&template(server, "exec_details"));
        session.handle(&template(server, "commission_report"));
        let fill = session.fill_list()[0].clone();
        {
            let f = fill.lock().unwrap();
            let exec = &server["exec_details"];
            assert_eq!(json!(f.execution.exec_id), exec["exec_id"]);
            assert_eq!(json!(f.time_ms), exec["time_ms"]);
            assert_eq!(json!(pyfloat::repr(f.execution.shares)), exec["shares"]);
            assert_eq!(
                json!(pyfloat::repr(f.commission.commission)),
                exec["commission"]
            );
            assert!(same(
                &exec["venue_fill"],
                &fill_json(&mapping::venue_fill(&f))
            ));
        }
        let log: Vec<String> = trade
            .lock()
            .unwrap()
            .log
            .iter()
            .map(|e| e.message.clone())
            .collect();
        assert_eq!(json!(log), server["exec_details"]["log"]);
        session.start_request(ReqKey::CompletedOrders);
        session.handle(&template(server, "completed_order"));
        session.handle(&template(server, "completed_orders_end"));
        let completed = session
            .trade_list()
            .into_iter()
            .find(|t| t.lock().unwrap().order.int("permId") == 900_002)
            .unwrap();
        {
            let t = completed.lock().unwrap();
            let expected = &server["completed_order"];
            assert_eq!(json!(t.status.status), expected["status"]);
            assert_eq!(json!(t.order.int("orderId")), expected["order_id"]);
            assert_eq!(json!(t.order.text("orderRef")), expected["order_ref"]);
            assert_eq!(
                json!(t.order.get("filledQuantity").as_text()),
                expected["filled_quantity"]
            );
            assert_eq!(contract_json(&t.contract), expected["contract"]);
        }
        session.start_request(ReqKey::Id(8));
        session.handle(&template(server, "contract_data"));
        session.handle(&template(server, "contract_data_end"));
        let details = session.pending.remove(&ReqKey::Id(8)).unwrap();
        assert!(details.done);
        let request = Contract::stock("AAPL", "NASDAQ");
        let contract = qualified(&request, &details.contracts[0]);
        assert_eq!(
            contract_json(&contract),
            server["contract_data"],
            "@ {version}"
        );
    }
}

/// Returns the JSON of SinoPac order fields as the generator writes them.
fn sj_fields_json(order: &sj::StockOrder) -> Value {
    json!({
        "action": order.action,
        "custom_field": order.custom_field,
        "order_cond": order.order_cond,
        "order_lot": order.order_lot,
        "price": {"float": pyfloat::repr(order.price)},
        "price_type": order.price_type,
        "quantity": order.quantity,
        "time_in_force": order.time_in_force,
    })
}

/// Checks the SinoPac mappings.
#[test]
fn sinopac_mappings_match_python() {
    let g = golden();
    let s = &g["sinopac"];
    for case in s["order_fields"].as_array().unwrap() {
        let request = request_from(&case["request"]);
        match sj::order_fields(&request, 1000) {
            Ok(order) => assert_eq!(sj_fields_json(&order), case["result"]["ok"], "{case}"),
            Err(error) => {
                assert_eq!(
                    error.code.as_str(),
                    case["result"]["error"]["code"],
                    "{case}"
                );
                assert_eq!(error.message, case["result"]["error"]["message"], "{case}");
            }
        }
    }
    for case in s["tags"].as_array().unwrap() {
        assert_eq!(
            json!(sj::tag(case["client_order_id"].as_str().unwrap())),
            case["tag"]
        );
    }
    for case in s["venue_states"].as_array().unwrap() {
        let trade = sj::SjTrade {
            id: "t0001".into(),
            action: "Buy".into(),
            quantity: json!(2),
            order_lot: case["order_lot"].as_str().unwrap().to_owned(),
            custom_field: String::new(),
            status: case["status"].as_str().unwrap().to_owned(),
            deal_quantity: case["deal_quantity"].clone(),
            msg: case["msg"].as_str().map(str::to_owned),
            code: "2330".into(),
            exchange: "TSE".into(),
        };
        let accounts = vec!["9A95-0000001".to_owned()];
        let ids = vec!["A123456789".to_owned()];
        let mask = |text: &str| sj::mask_identifiers(text, &accounts, &ids);
        let state = sj::venue_state("j1", &trade, 1000, 1_795_000_000_000, &mask);
        assert!(
            same(&case["state"], &state_json(state.as_ref())),
            "{case} vs {state:?}"
        );
    }
    for case in s["masks"].as_array().unwrap() {
        let list = |key: &str| -> Vec<String> {
            case[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            json!(sj::mask_identifiers(
                case["text"].as_str().unwrap(),
                &list("accounts"),
                &list("ids")
            )),
            case["masked"],
            "{case}"
        );
    }
    for case in s["listings"].as_array().unwrap() {
        let code = case["code"].as_str().unwrap();
        let exchange = case["exchange"].as_str().unwrap();
        assert_eq!(json!(sj::venue_of(exchange)), case["venue"]);
        assert_eq!(
            json!(sj::instrument_id(code, exchange)),
            case["instrument_id"]
        );
        let (held, note) = sj::unmanaged_holding(code, exchange);
        assert_eq!(json!([held, note]), case["unmanaged"]);
    }
    for case in s["fill_keys"].as_array().unwrap() {
        assert_eq!(
            json!(sj::fill_key("t0001", &sj::py_str(&case["seq"]))),
            case["key"]
        );
    }
    let _ = same_decimal(&json!({"decimal": "1"}), Decimal::ONE);
}
