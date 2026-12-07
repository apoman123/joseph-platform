// SPDX-License-Identifier: MIT
//! Encrypted LAN handoff of a workspace between two desktop instances.
//!
//! The sending instance opens a TCP port and shows its address and a
//! six-digit [`PairingCode`]; the user types both into the receiving
//! instance. The short code authenticates an ephemeral X25519 key exchange
//! with a CPace-style balanced PAKE (draft-irtf-cfrg-cpace): both sides
//! derive the Diffie-Hellman generator from the code and the session id,
//! so a man in the middle who does not know the code gets one guess per
//! connection and learns nothing to test codes offline. The sender allows
//! [`MAX_ATTEMPTS`] wrong attempts and then closes the offer.
//!
//! Messages (each a frame of a 4-byte big-endian length and a body):
//!
//! 1. receiver to sender: protocol tag and a 16-byte random nonce `nr`;
//! 2. sender to receiver: nonce `ns` and `Ys = X25519(ys, g)`, where
//!    `g = map_to_curve(SHA-512(tag, code, nr, ns))`;
//! 3. receiver to sender: `Yr = X25519(yr, g)` and a key confirmation;
//! 4. sender to receiver: the workspace, sealed;
//! 5. receiver to sender: a sealed acknowledgement.
//!
//! Both sides compute `K = X25519(y, Y_peer)`, reject an all-zero `K`
//! (a small-order point), and expand it with HKDF-SHA-256 over the
//! transcript (`nr`, `ns`, `Ys`, `Yr`) into one ChaCha20-Poly1305 key per
//! direction. Every sealed message binds the transcript hash as associated
//! data and uses a per-direction counter nonce. A wrong code shows up as a
//! failed key confirmation ([`HandoffError::WrongCode`]); no payload is
//! sent before the confirmation verifies.
//!
//! The protocol runs over any `Read + Write` stream ([`send_on`],
//! [`receive_on`]); [`HandoffOffer`] and [`receive_from`] wrap it in TCP
//! with timeouts. It is blocking and meant for a worker thread.
//!
//! Transfers stay on the local network ([`is_lan_address`]): the sender
//! listens only on one loopback, private or link-local interface address,
//! never on every interface, and drops connections from other addresses;
//! the receiver refuses to connect to an internet address.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead as _, KeyInit as _, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use curve25519_dalek::EdwardsPoint;
use hkdf::Hkdf;
use rand_core::{OsRng, RngCore as _};
use sha2::{Digest as _, Sha256, Sha512};
use subtle::ConstantTimeEq as _;
use thiserror::Error;
use zeroize::Zeroizing;

/// The protocol tag, also the domain separator of every derivation.
pub const PROTOCOL: &[u8] = b"joseph-handoff/1";

/// The number of digits in a pairing code.
pub const CODE_DIGITS: usize = 6;

/// The number of wrong-code connections a sender accepts before it closes
/// the offer.
pub const MAX_ATTEMPTS: u32 = 3;

/// The largest payload accepted, matching the Terminal's workspace file
/// limit (2 MiB of text) with room for UTF-8.
pub const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;

/// The largest frame accepted: the payload plus the AEAD tag.
const MAX_FRAME_BYTES: usize = MAX_PAYLOAD_BYTES + 64;

/// The key confirmation plaintext sent by the receiver.
const CONFIRM: &[u8] = b"confirm";

/// The acknowledgement plaintext sent by the receiver.
const ACK: &[u8] = b"ack";

/// Why a handoff failed.
#[derive(Debug, Error)]
pub enum HandoffError {
    /// Reports a network failure, including a timeout.
    #[error("the handoff connection failed: {0}")]
    Io(#[from] io::Error),
    /// Reports a peer that does not speak this protocol.
    #[error("the other side does not speak the handoff protocol: {0}")]
    Protocol(&'static str),
    /// Reports a failed key confirmation: the codes differ, or someone in
    /// between tried to guess.
    #[error("the pairing code does not match")]
    WrongCode,
    /// Reports a sealed message that failed authentication after pairing.
    #[error("a handoff message was tampered with")]
    Tampered,
    /// Reports a frame or payload above the size limit.
    #[error("the handoff payload exceeds {0} bytes")]
    TooLarge(usize),
    /// Reports a sender that gave up after too many wrong codes.
    #[error("too many wrong pairing codes; start a new handoff")]
    TooManyAttempts,
    /// Reports a sender whose offer expired before a receiver paired.
    #[error("the handoff offer expired")]
    Expired,
    /// Reports a malformed pairing code.
    #[error("a pairing code has {CODE_DIGITS} digits")]
    BadCode,
    /// Reports an address outside the local network.
    #[error(
        "{0} is not a local network address; handoffs use private, link-local or loopback addresses only"
    )]
    NotLocal(IpAddr),
}

/// Returns whether a handoff may use `ip`: an IPv4 loopback, private
/// (10/8, 172.16/12, 192.168/16) or link-local (169.254/16) address, or an
/// IPv6 loopback, unique local (fc00::/7) or link-local (fe80::/10) one.
/// Internet addresses, unspecified addresses (`0.0.0.0`, `::`) and
/// broadcast or multicast addresses are refused.
pub fn is_lan_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_lan_address(IpAddr::V4(v4)),
            None => {
                v6 == Ipv6Addr::LOCALHOST || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        },
    }
}

/// Returns `Ok(())` when `ip` is a local network address.
///
/// # Errors
///
/// Returns [`HandoffError::NotLocal`] for any other address.
fn require_lan(ip: IpAddr) -> Result<(), HandoffError> {
    if is_lan_address(ip) {
        Ok(())
    } else {
        Err(HandoffError::NotLocal(ip))
    }
}

/// A six-digit code shown by the sender and typed on the receiver.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode(Zeroizing<String>);

impl PairingCode {
    /// Returns a uniformly random code from the OS random source.
    pub fn generate() -> PairingCode {
        const RANGE: u32 = 1_000_000;
        // Rejection sampling keeps every code equally likely.
        let zone = u32::MAX - (u32::MAX % RANGE);
        loop {
            let value = OsRng.next_u32();
            if value < zone {
                return PairingCode(Zeroizing::new(format!("{:06}", value % RANGE)));
            }
        }
    }

    /// Reads a code typed by the user from `text`, ignoring spaces and
    /// dashes.
    ///
    /// # Errors
    ///
    /// Returns [`HandoffError::BadCode`] unless exactly six digits remain.
    pub fn parse(text: &str) -> Result<PairingCode, HandoffError> {
        let digits: String = text.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
        if digits.len() == CODE_DIGITS && digits.bytes().all(|b| b.is_ascii_digit()) {
            Ok(PairingCode(Zeroizing::new(digits)))
        } else {
            Err(HandoffError::BadCode)
        }
    }

    /// Returns the code of `self` for display, as `123 456`.
    pub fn display(&self) -> String {
        format!("{} {}", &self.0[..3], &self.0[3..])
    }
}

impl std::fmt::Debug for PairingCode {
    /// Writes a fixed placeholder instead of the code.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingCode(<redacted>)")
    }
}

/// Writes `body` as one frame to `stream`.
fn write_frame(stream: &mut impl Write, body: &[u8]) -> Result<(), HandoffError> {
    let len = u32::try_from(body.len()).map_err(|_| HandoffError::TooLarge(MAX_FRAME_BYTES))?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(HandoffError::TooLarge(MAX_FRAME_BYTES));
    }
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

/// Reads one frame of at most `max` bytes from `stream`.
fn read_frame(stream: &mut impl Read, max: usize) -> Result<Vec<u8>, HandoffError> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(HandoffError::TooLarge(max));
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body)?;
    Ok(body)
}

/// Returns the CPace generator for `code` and the session id `nr || ns`, as
/// an X25519 u-coordinate.
fn generator(code: &PairingCode, nr: &[u8; 16], ns: &[u8; 16]) -> [u8; 32] {
    let mut input = Zeroizing::new(Vec::with_capacity(96));
    for part in [PROTOCOL, b"generator".as_slice(), code.0.as_bytes(), nr, ns] {
        // Length prefixes keep the concatenation unambiguous.
        input.push(u8::try_from(part.len()).unwrap_or(u8::MAX));
        input.extend_from_slice(part);
    }
    // The single Elligator2 encode (the CPace "encode_to_curve" for X25519,
    // which does not need a uniform map) followed by cofactor clearing.
    // curve25519-dalek deprecates the name because the map is not a
    // uniform hash-to-curve; CPace does not require one.
    #[allow(deprecated)]
    let point = EdwardsPoint::nonspec_map_to_curve::<Sha512>(&input);
    point.to_montgomery().to_bytes()
}

/// Returns a fresh X25519 scalar from the OS random source.
fn ephemeral_scalar() -> Zeroizing<[u8; 32]> {
    let mut scalar = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(scalar.as_mut());
    scalar
}

/// The keys and transcript hash of a paired session.
struct SessionKeys {
    /// Holds the receiver-to-sender cipher.
    to_sender: ChaCha20Poly1305,
    /// Holds the sender-to-receiver cipher.
    to_receiver: ChaCha20Poly1305,
    /// Holds the transcript hash bound into every sealed message.
    transcript: [u8; 32],
}

/// Derives the session keys from the shared point `k` and the transcript
/// (`nr`, `ns`, `ys`, `yr`), rejecting an all-zero `k`.
fn derive_keys(
    k: &[u8; 32],
    nr: &[u8; 16],
    ns: &[u8; 16],
    ys: &[u8; 32],
    yr: &[u8; 32],
) -> Result<SessionKeys, HandoffError> {
    if bool::from(k.ct_eq(&[0u8; 32])) {
        return Err(HandoffError::Protocol("small-order key share"));
    }
    let mut transcript = Sha256::new();
    for part in [PROTOCOL, nr, ns, ys, yr] {
        transcript.update(part);
    }
    let transcript: [u8; 32] = transcript.finalize().into();
    let mut salt = [0u8; 32];
    salt[..16].copy_from_slice(nr);
    salt[16..].copy_from_slice(ns);
    let hkdf = Hkdf::<Sha256>::new(Some(&salt), k);
    let mut okm = Zeroizing::new([0u8; 64]);
    let mut info = Vec::with_capacity(PROTOCOL.len() + 32);
    info.extend_from_slice(PROTOCOL);
    info.extend_from_slice(&transcript);
    hkdf.expand(&info, okm.as_mut())
        .map_err(|_| HandoffError::Protocol("key derivation"))?;
    Ok(SessionKeys {
        to_sender: ChaCha20Poly1305::new(Key::from_slice(&okm[..32])),
        to_receiver: ChaCha20Poly1305::new(Key::from_slice(&okm[32..])),
        transcript,
    })
}

/// Returns the nonce for message number `counter` of one direction.
fn nonce(counter: u64) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[4..].copy_from_slice(&counter.to_be_bytes());
    *Nonce::from_slice(&bytes)
}

/// Seals `plaintext` as message `counter` with `cipher`, binding `aad`.
fn seal(
    cipher: &ChaCha20Poly1305,
    counter: u64,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, HandoffError> {
    cipher
        .encrypt(
            &nonce(counter),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| HandoffError::TooLarge(MAX_PAYLOAD_BYTES))
}

/// Opens message `counter` sealed with `cipher`, binding `aad`; returns
/// `None` when authentication fails.
fn open(cipher: &ChaCha20Poly1305, counter: u64, aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    cipher
        .decrypt(&nonce(counter), Payload { msg: sealed, aad })
        .ok()
}

/// Runs the sender side on an accepted `stream`: pairs with `code` and
/// sends `payload`.
///
/// # Errors
///
/// Returns [`HandoffError::WrongCode`] when the receiver's key confirmation
/// fails (nothing was sent), or another [`HandoffError`].
pub fn send_on<S: Read + Write>(
    stream: &mut S,
    code: &PairingCode,
    payload: &[u8],
) -> Result<(), HandoffError> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(HandoffError::TooLarge(MAX_PAYLOAD_BYTES));
    }
    let hello = read_frame(stream, 64)?;
    let nr: [u8; 16] = hello
        .strip_prefix(PROTOCOL)
        .and_then(|rest| rest.try_into().ok())
        .ok_or(HandoffError::Protocol("bad hello"))?;
    let mut ns = [0u8; 16];
    OsRng.fill_bytes(&mut ns);
    let g = generator(code, &nr, &ns);
    let ys_secret = ephemeral_scalar();
    let ys = x25519_dalek::x25519(*ys_secret, g);
    write_frame(stream, &[ns.as_slice(), ys.as_slice()].concat())?;

    let reply = read_frame(stream, 32 + CONFIRM.len() + 16)?;
    if reply.len() < 32 {
        return Err(HandoffError::Protocol("short key share"));
    }
    let (yr, confirmation) = reply.split_at(32);
    let yr: [u8; 32] = yr
        .try_into()
        .map_err(|_| HandoffError::Protocol("key share"))?;
    let k = Zeroizing::new(x25519_dalek::x25519(*ys_secret, yr));
    let keys = derive_keys(&k, &nr, &ns, &ys, &yr)?;
    let confirmed = open(&keys.to_sender, 0, &keys.transcript, confirmation)
        .is_some_and(|plain| plain == CONFIRM);
    if !confirmed {
        return Err(HandoffError::WrongCode);
    }
    let sealed = seal(&keys.to_receiver, 0, &keys.transcript, payload)?;
    write_frame(stream, &sealed)?;
    let ack = read_frame(stream, ACK.len() + 16)?;
    match open(&keys.to_sender, 1, &keys.transcript, &ack) {
        Some(plain) if plain == ACK => Ok(()),
        _ => Err(HandoffError::Tampered),
    }
}

/// Runs the receiver side on a connected `stream`: pairs with `code` and
/// returns the payload.
///
/// # Errors
///
/// Returns [`HandoffError::WrongCode`] when the sender closes the
/// connection after the key confirmation or the payload fails to open, or
/// another [`HandoffError`].
pub fn receive_on<S: Read + Write>(
    stream: &mut S,
    code: &PairingCode,
) -> Result<Vec<u8>, HandoffError> {
    let mut nr = [0u8; 16];
    OsRng.fill_bytes(&mut nr);
    write_frame(stream, &[PROTOCOL, nr.as_slice()].concat())?;
    let reply = read_frame(stream, 48)?;
    if reply.len() != 48 {
        return Err(HandoffError::Protocol("bad key share"));
    }
    let ns: [u8; 16] = reply[..16]
        .try_into()
        .map_err(|_| HandoffError::Protocol("nonce"))?;
    let ys: [u8; 32] = reply[16..]
        .try_into()
        .map_err(|_| HandoffError::Protocol("key share"))?;
    let g = generator(code, &nr, &ns);
    let yr_secret = ephemeral_scalar();
    let yr = x25519_dalek::x25519(*yr_secret, g);
    let k = Zeroizing::new(x25519_dalek::x25519(*yr_secret, ys));
    let keys = derive_keys(&k, &nr, &ns, &ys, &yr)?;
    let confirmation = seal(&keys.to_sender, 0, &keys.transcript, CONFIRM)?;
    write_frame(stream, &[yr.as_slice(), confirmation.as_slice()].concat())?;
    let sealed = match read_frame(stream, MAX_FRAME_BYTES) {
        Ok(sealed) => sealed,
        // The sender hangs up without a word when the confirmation fails.
        Err(HandoffError::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
            ) =>
        {
            return Err(HandoffError::WrongCode);
        }
        Err(e) => return Err(e),
    };
    let payload =
        open(&keys.to_receiver, 0, &keys.transcript, &sealed).ok_or(HandoffError::WrongCode)?;
    let ack = seal(&keys.to_sender, 1, &keys.transcript, ACK)?;
    write_frame(stream, &ack)?;
    Ok(payload)
}

/// A sender waiting for one receiver on a TCP port.
#[derive(Debug)]
pub struct HandoffOffer {
    /// Holds the listening socket.
    listener: TcpListener,
    /// Holds the code the receiver must type.
    code: PairingCode,
}

impl HandoffOffer {
    /// Opens an offer on the interface address `bind` (port 0 picks a free
    /// port) with a fresh code.
    ///
    /// # Errors
    ///
    /// Returns [`HandoffError::NotLocal`] when `bind` is not a local network
    /// address (`0.0.0.0`, which listens on every interface, included) and
    /// [`HandoffError::Io`] when the port cannot be opened.
    pub fn open(bind: SocketAddr) -> Result<HandoffOffer, HandoffError> {
        require_lan(bind.ip())?;
        Ok(HandoffOffer {
            listener: TcpListener::bind(bind)?,
            code: PairingCode::generate(),
        })
    }

    /// Returns the code of `self` to show the user.
    pub fn code(&self) -> &PairingCode {
        &self.code
    }

    /// Returns the address `self` listens on.
    ///
    /// # Errors
    ///
    /// Returns [`HandoffError::Io`] when the socket has no local address.
    pub fn local_addr(&self) -> Result<SocketAddr, HandoffError> {
        Ok(self.listener.local_addr()?)
    }

    /// Returns the port `self` listens on.
    ///
    /// # Errors
    ///
    /// Returns [`HandoffError::Io`] when the socket has no local address.
    pub fn port(&self) -> Result<u16, HandoffError> {
        Ok(self.listener.local_addr()?.port())
    }

    /// Accepts receivers until one pairs and takes `payload`, a receiver
    /// fails [`MAX_ATTEMPTS`] times, or `deadline` passes. Each connection
    /// gets `io_timeout` per read and write.
    ///
    /// # Errors
    ///
    /// Returns [`HandoffError::TooManyAttempts`], [`HandoffError::Expired`]
    /// or an I/O error of the listener.
    pub fn serve(
        self,
        payload: &[u8],
        deadline: Duration,
        io_timeout: Duration,
    ) -> Result<SocketAddr, HandoffError> {
        let started = Instant::now();
        self.listener.set_nonblocking(true)?;
        let mut failures = 0;
        loop {
            if started.elapsed() >= deadline {
                return Err(HandoffError::Expired);
            }
            let (mut stream, peer) = match self.listener.accept() {
                Ok(accepted) => accepted,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            // A peer outside the local network (through a port forward, say)
            // is dropped unanswered and costs no attempt.
            if !is_lan_address(peer.ip()) {
                drop(stream);
                continue;
            }
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(io_timeout))?;
            stream.set_write_timeout(Some(io_timeout))?;
            match send_on(&mut stream, &self.code, payload) {
                Ok(()) => return Ok(peer),
                // Any failed pairing (wrong code, garbage, a dropped
                // connection) costs an attempt, so probing is bounded.
                Err(_) => {
                    failures += 1;
                    if failures >= MAX_ATTEMPTS {
                        return Err(HandoffError::TooManyAttempts);
                    }
                }
            }
        }
    }
}

/// Connects to the sender at `addr` and receives its payload with `code`,
/// with `timeout` for the connection and each read and write.
///
/// # Errors
///
/// Returns [`HandoffError::NotLocal`] without connecting when `addr` is not
/// a local network address, or a [`HandoffError`] for network failures, a
/// wrong code or an invalid payload.
pub fn receive_from(
    addr: SocketAddr,
    code: &PairingCode,
    timeout: Duration,
) -> Result<Vec<u8>, HandoffError> {
    require_lan(addr.ip())?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    receive_on(&mut stream, code)
}

/// Returns this machine's primary address (the source address of the
/// default route), or loopback when there is none. No packet is sent. On a
/// computer whose primary address is an internet address,
/// [`HandoffOffer::open`] refuses it.
pub fn lan_address() -> IpAddr {
    let probe = || -> io::Result<IpAddr> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        // TEST-NET-1 (RFC 5737): connecting a UDP socket only picks a route.
        socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
        Ok(socket.local_addr()?.ip())
    };
    probe().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks code generation and parsing.
    #[test]
    fn codes_have_six_digits() {
        for _ in 0..100 {
            let code = PairingCode::generate();
            let shown = code.display();
            assert_eq!(shown.len(), 7);
            assert_eq!(PairingCode::parse(&shown).expect("parses"), code);
        }
        assert_eq!(
            PairingCode::parse("123-456").expect("parses").display(),
            "123 456"
        );
        for bad in ["12345", "1234567", "12a456", ""] {
            assert!(matches!(
                PairingCode::parse(bad),
                Err(HandoffError::BadCode)
            ));
        }
        assert!(!format!("{:?}", PairingCode::generate()).contains(char::is_numeric));
    }

    /// Checks that equal codes give equal generators and different codes
    /// or sessions give different ones.
    #[test]
    fn generator_depends_on_code_and_session() {
        let a = PairingCode::parse("111111").expect("parses");
        let b = PairingCode::parse("111112").expect("parses");
        let (nr, ns) = ([1u8; 16], [2u8; 16]);
        assert_eq!(generator(&a, &nr, &ns), generator(&a, &nr, &ns));
        assert_ne!(generator(&a, &nr, &ns), generator(&b, &nr, &ns));
        assert_ne!(generator(&a, &nr, &ns), generator(&a, &ns, &nr));
    }

    /// Checks that an all-zero shared point is refused.
    #[test]
    fn small_order_shares_are_refused() {
        let zero = [0u8; 32];
        assert!(matches!(
            derive_keys(&zero, &[0; 16], &[0; 16], &zero, &zero),
            Err(HandoffError::Protocol(_))
        ));
    }

    /// Checks which addresses count as the local network.
    #[test]
    fn only_local_network_addresses_are_allowed() {
        for local in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "172.31.255.1",
            "192.168.1.20",
            "169.254.10.10",
            "::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:192.168.1.20",
        ] {
            let ip: IpAddr = local.parse().expect("parses");
            assert!(is_lan_address(ip), "{local}");
        }
        for internet in [
            "0.0.0.0",
            "8.8.8.8",
            "172.32.0.1",
            "100.64.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "::",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
            "ff02::1",
        ] {
            let ip: IpAddr = internet.parse().expect("parses");
            assert!(!is_lan_address(ip), "{internet}");
        }
    }

    /// Checks frame size limits.
    #[test]
    fn frames_are_bounded() {
        let mut wire = Vec::new();
        write_frame(&mut wire, b"hello").expect("writes");
        assert_eq!(
            read_frame(&mut wire.as_slice(), 5).expect("reads"),
            b"hello"
        );
        assert!(matches!(
            read_frame(&mut wire.as_slice(), 4),
            Err(HandoffError::TooLarge(4))
        ));
    }
}
