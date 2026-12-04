// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_sessions_system.py`: the session
//! calendars of the market engine.
//!
//! `GET /v1/calendars/{XTAI|XNYS|USBOND|24x7}/sessions` answers from the
//! engine's calendars alone, so fixed historical and scheduled windows give
//! the same result on every run.

use joseph_system_tests::clock::{DAY_MS, ny_day_ms, ny_ms, taipei_ms};
use joseph_system_tests::values::text;
use joseph_system_tests::{Session, session};
use serde_json::Value;

/// Fetches and validates the sessions of `calendar` in `[from_ms, to_ms)`,
/// asserting a 200 response that echoes the calendar and the window.
fn sessions(s: &Session, calendar: &str, from_ms: i64, to_ms: i64) -> Vec<Value> {
    let body = s
        .market()
        .get(
            &format!("/v1/calendars/{calendar}/sessions"),
            &[
                ("from_ms", from_ms.to_string()),
                ("to_ms", to_ms.to_string()),
            ],
        )
        .expect_json(&[200]);
    s.validate("market.schema.json", "SessionList", &body);
    assert_eq!(body["calendar"], calendar);
    assert_eq!(body["from_ms"].as_i64(), Some(from_ms));
    assert_eq!(body["to_ms"].as_i64(), Some(to_ms));
    body["sessions"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| panic!("sessions is not a list: {body}"))
}

/// Returns the `day` of every session.
fn days(sessions: &[Value]) -> Vec<&str> {
    sessions
        .iter()
        .map(|session| text(&session["day"]))
        .collect()
}

/// Returns the session of `day`.
fn on<'a>(sessions: &'a [Value], day: &str) -> &'a Value {
    sessions
        .iter()
        .find(|session| session["day"] == day)
        .unwrap_or_else(|| panic!("no session on {day}"))
}

/// Returns `(open_ms, close_ms)` of `session`.
fn bounds(session: &Value) -> (Option<i64>, Option<i64>) {
    (session["open_ms"].as_i64(), session["close_ms"].as_i64())
}

/// Checks that XNYS has no 2026-11-26 session and closes 2026-11-27 at 13:00 ET.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_xnys_skips_thanksgiving_and_closes_early_the_day_after() {
    let Some(s) = session() else { return };
    let list = sessions(&s, "XNYS", ny_day_ms(2026, 11, 23), ny_day_ms(2026, 11, 30));
    assert_eq!(
        days(&list),
        ["2026-11-23", "2026-11-24", "2026-11-25", "2026-11-27"]
    );
    assert_eq!(
        bounds(on(&list, "2026-11-25")),
        (
            Some(ny_ms(2026, 11, 25, 9, 30)),
            Some(ny_ms(2026, 11, 25, 16, 0))
        )
    );
    assert_eq!(
        bounds(on(&list, "2026-11-27")),
        (
            Some(ny_ms(2026, 11, 27, 9, 30)),
            Some(ny_ms(2026, 11, 27, 13, 0))
        )
    );
}

/// Checks that XTAI trades Feb 1 2027, is shut Feb 2-10 and reopens Feb 11 09:00.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_xtai_closes_for_lunar_new_year_2027() {
    let Some(s) = session() else { return };
    let list = sessions(
        &s,
        "XTAI",
        taipei_ms(2027, 1, 25, 0, 0),
        taipei_ms(2027, 2, 20, 0, 0),
    );
    assert_eq!(
        days(&list),
        [
            "2027-01-25",
            "2027-01-26",
            "2027-01-27",
            "2027-01-28",
            "2027-01-29",
            "2027-02-01",
            "2027-02-11",
            "2027-02-12",
            "2027-02-15",
            "2027-02-16",
            "2027-02-17",
            "2027-02-18",
            "2027-02-19",
        ]
    );
    assert_eq!(
        bounds(on(&list, "2027-02-11")),
        (
            Some(taipei_ms(2027, 2, 11, 9, 0)),
            Some(taipei_ms(2027, 2, 11, 13, 30))
        )
    );
}

/// Checks that USBOND has a Good Friday 2026-04-03 session and XNYS has none that day.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_usbond_has_a_good_friday_2026_session() {
    let Some(s) = session() else { return };
    let list = sessions(&s, "USBOND", ny_day_ms(2026, 3, 30), ny_day_ms(2026, 4, 7));
    assert_eq!(
        days(&list),
        [
            "2026-03-30",
            "2026-03-31",
            "2026-04-01",
            "2026-04-02",
            "2026-04-03",
            "2026-04-06",
        ]
    );
    assert_eq!(
        bounds(on(&list, "2026-04-03")),
        (
            Some(ny_ms(2026, 4, 3, 8, 0)),
            Some(ny_ms(2026, 4, 3, 17, 0))
        )
    );
    let nyse = sessions(&s, "XNYS", ny_day_ms(2026, 4, 3), ny_day_ms(2026, 4, 4));
    assert!(nyse.is_empty(), "{nyse:?}");
}

/// Checks that the 24x7 calendar never closes, so a whole year lists no sessions.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_continuous_calendar_has_no_sessions() {
    let Some(s) = session() else { return };
    let start = ny_day_ms(2026, 1, 1);
    assert!(sessions(&s, "24x7", start, start + 365 * DAY_MS).is_empty());
}

/// Checks that unknown (or wrongly cased) calendar ids are a contract 404.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_unknown_calendar_is_not_found() {
    let Some(s) = session() else { return };
    for calendar in ["LSE", "xnys"] {
        let body = s
            .market()
            .get(
                &format!("/v1/calendars/{calendar}/sessions"),
                &[("from_ms", "0".into()), ("to_ms", "1000".into())],
            )
            .expect_json(&[404]);
        s.validate("common.schema.json", "ErrorResponse", &body);
        assert_eq!(body["code"], "NOT_FOUND");
    }
}

/// Checks that the XNYS session window `params` is refused with 422.
fn bad_session_window_is_rejected(s: &Session, params: &[(&str, i64)]) {
    let query: Vec<(&str, String)> = params
        .iter()
        .map(|(name, value)| (*name, value.to_string()))
        .collect();
    let body = s
        .market()
        .get("/v1/calendars/XNYS/sessions", &query)
        .expect_json(&[422]);
    s.validate("common.schema.json", "ErrorResponse", &body);
    assert_eq!(body["code"], "VALIDATION_FAILED");
}

/// Checks that a window over 400 days is refused (`[over-400-days]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_bad_session_windows_are_rejected_over_400_days() {
    let Some(s) = session() else { return };
    bad_session_window_is_rejected(&s, &[("from_ms", 0), ("to_ms", 401 * DAY_MS)]);
}

/// Checks that an empty window is refused (`[empty]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_bad_session_windows_are_rejected_empty() {
    let Some(s) = session() else { return };
    bad_session_window_is_rejected(&s, &[("from_ms", 5_000), ("to_ms", 5_000)]);
}

/// Checks that a reversed window is refused (`[reversed]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_bad_session_windows_are_rejected_reversed() {
    let Some(s) = session() else { return };
    bad_session_window_is_rejected(&s, &[("from_ms", 9_000), ("to_ms", 5_000)]);
}

/// Checks that a negative start is refused (`[negative]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_bad_session_windows_are_rejected_negative() {
    let Some(s) = session() else { return };
    bad_session_window_is_rejected(&s, &[("from_ms", -1), ("to_ms", 5_000)]);
}

/// Checks that an open-ended window is refused (`[missing-end]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_bad_session_windows_are_rejected_missing_end() {
    let Some(s) = session() else { return };
    bad_session_window_is_rejected(&s, &[("from_ms", 5_000)]);
}

/// Checks that exactly 400 days is the largest window and lists every session.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_a_400_day_window_is_accepted() {
    let Some(s) = session() else { return };
    let start = ny_day_ms(2026, 1, 1);
    let list = sessions(&s, "XNYS", start, start + 400 * DAY_MS);
    // 251 sessions in 2026, then 2027-01-04 .. 02-04 without MLK Day.
    assert_eq!(list.len(), 274);
    let days = days(&list);
    assert_eq!(
        (days[0], days[days.len() - 1]),
        ("2026-01-02", "2027-02-04")
    );
    let opens: Vec<i64> = list
        .iter()
        .map(|session| session["open_ms"].as_i64().expect("open_ms"))
        .collect();
    assert!(opens.windows(2).all(|pair| pair[0] <= pair[1]), "{opens:?}");
}
