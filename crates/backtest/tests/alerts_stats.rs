// Copyright (c) 2026 apoman123
// SPDX-License-Identifier: MIT
//! Order-alert metadata and trade statistics: what each [`Command`]
//! variant says about the alerts its fills raise ([`order_alerts_of`]),
//! the alert/when/comment builders of the argument structs and their JSON
//! round trip, the SDK boundary checks ([`check_command`],
//! [`ScriptSession::send`]) and `Broker::avg_winning_trade_percent` /
//! `avg_losing_trade_percent` over a two-trade run — one winner, one
//! loser — whose numbers are worked by hand below.

use joseph_backtest::{
    Bar, Broker, CloseAllArgs, CloseArgs, Command, Direction, EntryArgs, ExitArgs, OrderKind,
    Props, RiskRule, ScriptError, ScriptSession, check_command, order_alerts_of,
};

/// Milliseconds in a day.
const DAY: i64 = 86_400_000;

/// Returns daily bars from `(open, high, low, close)` tuples.
fn bars(prices: &[(f64, f64, f64, f64)]) -> Vec<Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(i, &(o, h, l, c))| Bar::new(i as i64 * DAY, o, h, l, c, 1.0))
        .collect()
}

/// An entry command carries its alert settings into the alert metadata.
#[test]
fn entry_and_order_carry_their_alert_settings() {
    let args = EntryArgs::new("O", Direction::Long)
        .qty(2.0)
        .alert_message("filled")
        .disable_alert(true)
        .when(false)
        .comment("c");
    let a = order_alerts_of(&Command::Entry(args.clone())).expect("an entry");
    assert_eq!((a.id.as_str(), a.kind), ("O", Some(OrderKind::Entry)));
    assert_eq!(a.message, "filled");
    assert!(a.disabled);
    assert_eq!(
        (a.profit.as_str(), a.loss.as_str(), a.trailing.as_str()),
        ("", "", "")
    );
    let o = order_alerts_of(&Command::Order(args)).expect("an order");
    assert_eq!(o.kind, Some(OrderKind::Order));
    assert_eq!(o.message, "filled");
    assert!(o.disabled);
}

/// An exit command carries the profit, loss and trailing messages.
#[test]
fn exit_carries_profit_loss_and_trailing_messages() {
    let x = ExitArgs::new("X", "O")
        .alert_message("out")
        .alert_profit("win")
        .alert_loss("lose")
        .alert_trailing("trail")
        .disable_alert(false)
        .when(true);
    let a = order_alerts_of(&Command::Exit(x)).expect("an exit");
    assert_eq!(a.id, "X");
    assert_eq!(a.kind, Some(OrderKind::Exit));
    assert_eq!(a.message, "out");
    assert_eq!(a.profit, "win");
    assert_eq!(a.loss, "lose");
    assert_eq!(a.trailing, "trail");
    assert!(!a.disabled);
}

/// The closes carry their alert settings; `close_all` has no id; the
/// cancels and the risk rules place nothing.
#[test]
fn closes_carry_alerts_and_cancels_place_nothing() {
    let c = CloseArgs::new("O")
        .alert_message("closing")
        .disable_alert(true);
    let a = order_alerts_of(&Command::Close(c)).expect("a close");
    assert_eq!(a.id, "O");
    assert_eq!(a.kind, Some(OrderKind::Close));
    assert_eq!(a.message, "closing");
    assert!(a.disabled);
    let ca = CloseAllArgs::new().alert_message("all out").when(false);
    let a = order_alerts_of(&Command::CloseAll(ca)).expect("a close all");
    assert_eq!(a.id, "");
    assert_eq!(a.kind, Some(OrderKind::Close));
    assert_eq!(a.message, "all out");
    assert!(!a.disabled);
    assert_eq!(order_alerts_of(&Command::Cancel { id: "O".into() }), None);
    assert_eq!(order_alerts_of(&Command::CancelAll), None);
    assert_eq!(
        order_alerts_of(&Command::Risk(RiskRule::AllowEntryIn { direction: None })),
        None
    );
}

/// The builders set the fields they document, and the defaults stay out
/// of the JSON.
#[test]
fn builders_and_json_round_trip() {
    let e = EntryArgs::new("O", Direction::Short)
        .qty(3.0)
        .limit(99.0)
        .stop(101.0)
        .comment("entry");
    assert_eq!(e.direction, Direction::Short);
    assert_eq!(e.qty, Some(3.0));
    assert_eq!(e.limit, Some(99.0));
    assert_eq!(e.stop, Some(101.0));
    assert_eq!(e.comment, "entry");
    assert_eq!(e.when, None);
    assert!(!e.disable_alert);

    let x = ExitArgs::new("X", "O")
        .qty_percent(50.0)
        .profit(10.0)
        .loss(5.0);
    assert_eq!(x.from_entry, "O");
    assert_eq!(x.qty_percent, Some(50.0));
    assert_eq!(x.profit, Some(10.0));
    assert_eq!(x.loss, Some(5.0));

    let c = CloseArgs::new("O").comment("cc");
    assert_eq!(
        (c.id.as_str(), c.qty, c.comment.as_str()),
        ("O", None, "cc")
    );
    let ca = CloseAllArgs {
        immediately: true,
        ..CloseAllArgs::new().comment("ca")
    };
    assert_eq!(ca.comment, "ca");
    assert!(ca.immediately);

    // The alert arguments appear only when set.
    let json = serde_json::to_string(&e).expect("serialize");
    assert!(!json.contains("alert_message"), "{json}");
    assert!(!json.contains("disable_alert"), "{json}");
    assert!(!json.contains("\"when\""), "{json}");
    let loud = EntryArgs::new("O", Direction::Long)
        .alert_message("m")
        .disable_alert(true)
        .when(false);
    let json = serde_json::to_string(&loud).expect("serialize");
    assert!(json.contains("\"alert_message\":\"m\""), "{json}");
    assert!(json.contains("\"disable_alert\":true"), "{json}");
    assert!(json.contains("\"when\":false"), "{json}");
    let back: EntryArgs = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back, loud);
}

/// `check_command` refuses the out-of-bounds SDK arguments and accepts
/// the well-formed ones.
#[test]
fn check_command_bounds() {
    assert!(
        check_command(&Command::Entry(
            EntryArgs::new("O", Direction::Long).qty(1.0)
        ))
        .is_ok()
    );
    assert!(check_command(&Command::CloseAll(CloseAllArgs::new())).is_ok());
    assert!(check_command(&Command::CancelAll).is_ok());
    assert!(check_command(&Command::Risk(RiskRule::AllowEntryIn { direction: None })).is_ok());
    // An empty id, a zero quantity, an over-100 percent and a negative
    // position size are all refused.
    assert!(check_command(&Command::Entry(EntryArgs::new("", Direction::Long))).is_err());
    assert!(
        check_command(&Command::Entry(
            EntryArgs::new("O", Direction::Long).qty(0.0)
        ))
        .is_err()
    );
    assert!(check_command(&Command::Exit(ExitArgs::new("X", "O").qty_percent(150.0))).is_err());
    assert!(
        check_command(&Command::Risk(RiskRule::MaxPositionSize {
            contracts: -1.0
        }))
        .is_err()
    );
    let err = check_command(&Command::Entry(
        EntryArgs::new("O", Direction::Long).qty(0.0),
    ))
    .expect_err("a zero quantity");
    assert!(matches!(err, ScriptError::Command(_)), "{err:?}");
}

/// A session that is not running on a bar refuses orders, and protective
/// levels recorded outside a bar are dropped.
#[test]
fn session_refuses_orders_outside_a_bar() {
    let mut session = ScriptSession::new(Props::default(), serde_json::Map::new());
    let err = session
        .send(Command::Entry(EntryArgs::new("O", Direction::Long)))
        .expect_err("no bar is running");
    assert!(matches!(err, ScriptError::Command(_)), "{err:?}");
    session.protect("long", Some(90.0), Some(110.0));
    assert!(session.protections.is_empty());
}

/// One winner and one loser on hand-made bars: buy 1 at the open of bar
/// 1 (100), close at the open of bar 2 (110) — +10 on a 100 entry value,
/// so +10%; buy 1 at the open of bar 3 (110), close at the open of bar 4
/// (105) — −5 on a 110 entry value, so −4.5454…%. Orders placed on a bar
/// fill at the next bar's open (`process_orders_on_close` is off).
#[test]
fn avg_trade_percents_split_wins_and_losses() {
    let data = bars(&[
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 101.0, 99.0, 100.0),
        (110.0, 111.0, 109.0, 110.0),
        (110.0, 111.0, 109.0, 110.0),
        (105.0, 106.0, 104.0, 105.0),
    ]);
    let mut broker = Broker::new(Props::default());
    for (i, bar) in data.iter().enumerate() {
        broker.new_day();
        broker.open_bar(i, bar);
        match i {
            0 => broker.apply(&Command::Entry(
                EntryArgs::new("O", Direction::Long).qty(1.0),
            )),
            1 => broker.apply(&Command::Close(CloseArgs::new("O"))),
            2 => broker.apply(&Command::Entry(
                EntryArgs::new("O", Direction::Long).qty(1.0),
            )),
            3 => broker.apply(&Command::Close(CloseArgs::new("O"))),
            _ => {}
        }
        broker.close_bar(bar);
    }
    assert_eq!(broker.trades.len(), 2, "two closed trades");
    let win = broker.avg_winning_trade_percent().expect("a winner");
    let lose = broker.avg_losing_trade_percent().expect("a loser");
    assert!((win - 10.0).abs() < 1e-9, "winner: {win}");
    assert!(
        (lose - (100.0 * -5.0 / 110.0)).abs() < 1e-9,
        "loser: {lose}"
    );
    assert_eq!(broker.avg_winning_trade(), Some(10.0));
    assert_eq!(broker.avg_losing_trade(), Some(-5.0));
}
