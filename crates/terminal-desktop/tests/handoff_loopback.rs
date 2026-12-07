// SPDX-License-Identifier: MIT
//! LAN handoff protocol tests over loopback TCP.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::thread;
use std::time::Duration;

use joseph_terminal_desktop::handoff::{
    HandoffError, HandoffOffer, MAX_ATTEMPTS, PairingCode, receive_from,
};

/// Holds a workspace document like the ones handed off.
const WORKSPACE: &str =
    r#"{"schema_version":2,"workspace_id":"w","layout":"1","charts":[],"sync":{"crosshair":true}}"#;

/// Holds the per-operation timeout of the tests.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Opens an offer on a free loopback port and returns it with its address.
fn offer() -> (HandoffOffer, SocketAddr) {
    let offer = HandoffOffer::open(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("binds");
    let port = offer.port().expect("has a port");
    (offer, SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

/// Returns a code that differs from `code` in its last digit.
fn other_code(code: &PairingCode) -> PairingCode {
    let shown = code.display();
    let last = shown
        .chars()
        .last()
        .and_then(|c| c.to_digit(10))
        .unwrap_or(0);
    let replaced = format!("{}{}", &shown[..shown.len() - 1], (last + 1) % 10);
    PairingCode::parse(&replaced).expect("six digits")
}

/// Checks that a receiver with the right code gets the workspace intact.
#[test]
fn workspace_arrives_with_the_right_code() {
    let (offer, addr) = offer();
    let code = offer.code().clone();
    let sender = thread::spawn(move || offer.serve(WORKSPACE.as_bytes(), TIMEOUT, TIMEOUT));
    let received = receive_from(addr, &code, TIMEOUT).expect("receives");
    assert_eq!(received, WORKSPACE.as_bytes());
    let peer = sender
        .join()
        .expect("sender thread")
        .expect("sender succeeds");
    assert!(peer.ip().is_loopback());
}

/// Checks that a wrong code learns nothing, and that the sender still
/// serves a later receiver with the right code.
#[test]
fn wrong_code_is_refused_then_right_code_succeeds() {
    let (offer, addr) = offer();
    let code = offer.code().clone();
    let sender = thread::spawn(move || offer.serve(WORKSPACE.as_bytes(), TIMEOUT, TIMEOUT));
    let wrong = receive_from(addr, &other_code(&code), TIMEOUT);
    assert!(matches!(wrong, Err(HandoffError::WrongCode)), "{wrong:?}");
    let received = receive_from(addr, &code, TIMEOUT).expect("receives");
    assert_eq!(received, WORKSPACE.as_bytes());
    sender
        .join()
        .expect("sender thread")
        .expect("sender succeeds");
}

/// Checks that the sender closes the offer after too many wrong codes.
#[test]
fn sender_gives_up_after_max_attempts() {
    let (offer, addr) = offer();
    let code = offer.code().clone();
    let sender = thread::spawn(move || offer.serve(WORKSPACE.as_bytes(), TIMEOUT, TIMEOUT));
    for _ in 0..MAX_ATTEMPTS {
        let result = receive_from(addr, &other_code(&code), TIMEOUT);
        assert!(matches!(result, Err(HandoffError::WrongCode)), "{result:?}");
    }
    let outcome = sender.join().expect("sender thread");
    assert!(
        matches!(outcome, Err(HandoffError::TooManyAttempts)),
        "{outcome:?}"
    );
    assert!(
        receive_from(addr, &code, TIMEOUT).is_err(),
        "offer is closed"
    );
}

/// Checks that a peer speaking another protocol costs an attempt and that
/// nothing readable crosses the wire.
#[test]
fn garbage_peer_gets_nothing() {
    let (offer, addr) = offer();
    let code = offer.code().clone();
    let sender = thread::spawn(move || offer.serve(WORKSPACE.as_bytes(), TIMEOUT, TIMEOUT));
    let mut stream = TcpStream::connect(addr).expect("connects");
    stream.set_read_timeout(Some(TIMEOUT)).expect("timeout");
    stream
        .write_all(&[0, 0, 0, 5, b'h', b'e', b'l', b'l', b'o'])
        .expect("writes");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    assert!(reply.is_empty(), "the sender answers garbage with nothing");
    let received = receive_from(addr, &code, TIMEOUT).expect("receives");
    assert_eq!(received, WORKSPACE.as_bytes());
    sender
        .join()
        .expect("sender thread")
        .expect("sender succeeds");
}

/// Checks that an offer never listens on every interface or an internet
/// address, and that a receiver never connects to an internet address.
#[test]
fn handoffs_stay_on_the_local_network() {
    for bind in ["0.0.0.0:0", "[::]:0", "203.0.113.7:0"] {
        let bind: SocketAddr = bind.parse().expect("parses");
        assert!(
            matches!(HandoffOffer::open(bind), Err(HandoffError::NotLocal(ip)) if ip == bind.ip()),
            "{bind}"
        );
    }
    let (offer, addr) = offer();
    assert_eq!(offer.local_addr().expect("bound"), addr);
    let code = offer.code().clone();
    // TEST-NET-3 (RFC 5737): refused before any connection is attempted.
    let internet: SocketAddr = "203.0.113.7:52000".parse().expect("parses");
    let refused = receive_from(internet, &code, TIMEOUT);
    assert!(
        matches!(refused, Err(HandoffError::NotLocal(ip)) if ip == internet.ip()),
        "{refused:?}"
    );
}

/// Checks that an offer nobody answers expires.
#[test]
fn unanswered_offer_expires() {
    let (offer, _) = offer();
    let outcome = offer.serve(WORKSPACE.as_bytes(), Duration::from_millis(100), TIMEOUT);
    assert!(matches!(outcome, Err(HandoffError::Expired)), "{outcome:?}");
}

/// Checks a payload at the Terminal's 2 MiB file limit.
#[test]
fn large_workspace_round_trips() {
    let big = format!(r#"{{"pad":"{}"}}"#, "x".repeat(2 * 1024 * 1024 - 16));
    let (offer, addr) = offer();
    let code = offer.code().clone();
    let payload = big.clone();
    let sender = thread::spawn(move || offer.serve(payload.as_bytes(), TIMEOUT, TIMEOUT));
    let received = receive_from(addr, &code, TIMEOUT).expect("receives");
    assert_eq!(received, big.as_bytes());
    sender
        .join()
        .expect("sender thread")
        .expect("sender succeeds");
}
