// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! SMTP e-mail sender: a port of the Python service's `EmailSender`
//! (`alerts/adapters/channels.py`, which uses `smtplib` and
//! `email.message.EmailMessage`).
//!
//! Each message opens a new connection, upgrades it with STARTTLS (the
//! server certificate is verified against the WebPKI roots plus the
//! `SSL_CERT_FILE` bundle, like Python's default SSL context), logs in with
//! AUTH PLAIN or LOGIN when a user and password are configured, sends one
//! `text/plain` UTF-8 message with Python's headers and transfer encoding,
//! and quits. A refused recipient is permanent; every other SMTP or socket
//! failure is retried.

use super::{
    channels::DeliveryError,
    model::{format_text, py_str, redact},
};
use joseph_market_store::DeliveryRecord;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};

/// Socket timeout of each SMTP step, as `smtplib.SMTP(..., timeout=10)`.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Longest line of an e-mail body before a transfer encoding is chosen.
const MAX_LINE: usize = 78;

/// SMTP failure, rendered like the `smtplib` exception it mirrors.
#[derive(Debug)]
enum SmtpError {
    /// A reply with an unexpected code: `(class, code, text)`.
    Reply(&'static str, u16, String),
    /// Every recipient was refused: `(address, code, text)`.
    Refused(String, u16, String),
    /// The server lacks a required extension, or the client gave up.
    Protocol(&'static str, String),
    /// A socket or TLS failure.
    Io(String),
}

impl SmtpError {
    /// Formats the error like `f"{type(err).__name__}: {err}"`.
    fn text(&self) -> String {
        match self {
            Self::Reply(class, code, text) => format!("{class}: ({code}, b{})", bytes_repr(text)),
            Self::Refused(address, code, text) => {
                format!(
                    "{{{}: ({code}, b{})}}",
                    bytes_repr(address),
                    bytes_repr(text)
                )
            }
            Self::Protocol(class, text) => format!("{class}: {text}"),
            Self::Io(text) => format!("OSError: {text}"),
        }
    }
}

impl From<std::io::Error> for SmtpError {
    /// Wraps a socket failure.
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

/// Quotes `text` like Python's `repr` of a string (or the bytes suffix).
fn bytes_repr(text: &str) -> String {
    crate::api::error::py_repr(text)
}

/// Settings of the e-mail sender (`JOSEPH_SMTP_*`).
#[derive(Clone)]
pub struct Smtp {
    /// Server host.
    pub host: String,
    /// Server port.
    pub port: u16,
    /// Sender address.
    pub from: String,
    /// Login user; login happens only with a password too.
    pub username: Option<String>,
    /// Login password.
    pub password: Option<String>,
    /// Upgrade with STARTTLS before login.
    pub starttls: bool,
    /// TLS client configuration.
    pub tls: Arc<ClientConfig>,
    /// Name sent in EHLO.
    pub local_hostname: String,
}

/// Returns the TLS configuration that trusts the WebPKI roots and the
/// certificates of the `SSL_CERT_FILE` bundle, if set.
pub fn default_tls() -> Arc<ClientConfig> {
    use tokio_rustls::rustls::pki_types::{CertificateDer, pem::PemObject};
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = std::env::var_os("SSL_CERT_FILE")
        && let Ok(certs) = CertificateDer::pem_file_iter(path)
    {
        for cert in certs.flatten() {
            let _ = roots.add(cert);
        }
    }
    tls_with_roots(roots)
}

/// Returns a TLS configuration trusting `roots`.
pub fn tls_with_roots(roots: RootCertStore) -> Arc<ClientConfig> {
    // The workspace builds rustls on ring only (no aws-lc-rs); rustls
    // deprecates this constructor because ring lacks post-quantum key
    // exchange, which SMTP servers do not require.
    #[allow(deprecated)]
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map(|builder| builder.with_root_certificates(roots).with_no_client_auth());
    match config {
        Ok(config) => Arc::new(config),
        // The ring provider supports the default versions.
        Err(_) => unreachable!("the ring provider supports TLS 1.2 and 1.3"),
    }
}

/// Returns this host's name for EHLO.
pub fn local_hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "localhost".into())
}

/// A connection that is plain text before STARTTLS and encrypted after.
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// One SMTP session.
struct Session {
    /// Buffered connection.
    stream: BufReader<Box<dyn Stream>>,
    /// Extensions of the last EHLO reply, lowercase, with their parameters.
    features: Vec<(String, String)>,
    /// Whether EHLO (or HELO) was answered on this connection state.
    greeted: bool,
    /// Whether the server speaks ESMTP.
    esmtp: bool,
}

impl Session {
    /// Reads one possibly multi-line reply.
    async fn reply(&mut self) -> Result<(u16, String), SmtpError> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let read = tokio::time::timeout(TIMEOUT, self.stream.read_line(&mut line))
                .await
                .map_err(|_| SmtpError::Io("timed out".into()))??;
            if read == 0 {
                return Err(SmtpError::Protocol(
                    "SMTPServerDisconnected",
                    "Connection unexpectedly closed".into(),
                ));
            }
            let line = line.trim_end_matches(['\r', '\n']);
            let code = line.get(..3).and_then(|code| code.parse::<u16>().ok());
            let Some(code) = code else {
                return Err(SmtpError::Reply("SMTPResponseException", 0, line.into()));
            };
            lines.push(line.get(4..).unwrap_or_default().to_owned());
            if line.as_bytes().get(3) != Some(&b'-') {
                return Ok((code, lines.join("\n")));
            }
        }
    }

    /// Sends `command` and reads its reply.
    async fn command(&mut self, command: &str) -> Result<(u16, String), SmtpError> {
        let line = format!("{command}\r\n");
        let write = self.stream.get_mut().write_all(line.as_bytes());
        tokio::time::timeout(TIMEOUT, write)
            .await
            .map_err(|_| SmtpError::Io("timed out".into()))??;
        self.reply().await
    }

    /// Greets the server with EHLO (or HELO when EHLO is refused) unless
    /// done, recording the advertised extensions.
    async fn greet(&mut self, name: &str) -> Result<(), SmtpError> {
        if self.greeted {
            return Ok(());
        }
        let (code, text) = self.command(&format!("ehlo {name}")).await?;
        if code == 250 {
            self.esmtp = true;
            self.features = text
                .lines()
                .skip(1)
                .map(|line| {
                    let (key, value) = line.split_once(' ').unwrap_or((line, ""));
                    (key.to_ascii_lowercase(), value.trim().to_owned())
                })
                .collect();
        } else {
            let (code, text) = self.command(&format!("helo {name}")).await?;
            if code != 250 {
                return Err(SmtpError::Reply("SMTPHeloError", code, text));
            }
            self.esmtp = false;
            self.features.clear();
        }
        self.greeted = true;
        Ok(())
    }

    /// Returns the parameters of extension `name`, if advertised.
    fn feature(&self, name: &str) -> Option<&str> {
        self.features
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Encodes `bytes` as standard base64.
fn b64(bytes: &[u8]) -> String {
    data_encoding::BASE64.encode(bytes)
}

/// Encodes `body` like Python's `quoprimime.body_encode(body, 78)`, where
/// `body` holds one character per byte (Latin-1).
fn quoted_printable(body: &[u8]) -> String {
    let safe = |byte: u8| (b' '..=b'~').contains(&byte) && byte != b'=' || byte == b'\t';
    if body.is_empty() {
        return String::new();
    }
    let mut text = String::new();
    for &byte in body {
        if safe(byte) || byte == b'\r' || byte == b'\n' {
            text.push(char::from(byte));
        } else {
            text.push_str(&format!("={byte:02X}"));
        }
    }
    let mut lines: Vec<&str> = Vec::new();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let end = rest.find(['\r', '\n']).unwrap_or(rest.len());
        lines.push(&rest[..end]);
        rest = &rest[end..];
        if rest.starts_with("\r\n") {
            rest = &rest[2..];
        } else if !rest.is_empty() {
            rest = &rest[1..];
        }
    }
    let quote = |ch: char| format!("={:02X}", ch as u32);
    let mut encoded: Vec<String> = Vec::new();
    for line in lines {
        let chars: Vec<char> = line.chars().collect();
        let len = chars.len() as isize;
        let mut start: isize = 0;
        let last_start = len - 1 - MAX_LINE as isize;
        let slice = |from: isize, to: isize| -> String {
            chars[from.max(0) as usize..to.clamp(0, len) as usize]
                .iter()
                .collect()
        };
        while start <= last_start {
            let stop = start + MAX_LINE as isize - 1;
            if chars[(stop - 2) as usize] == '=' {
                encoded.push(slice(start, stop - 1));
                start = stop - 2;
            } else if chars[(stop - 1) as usize] == '=' {
                encoded.push(slice(start, stop));
                start = stop - 1;
            } else {
                encoded.push(slice(start, stop) + "=");
                start = stop;
            }
        }
        match chars.last() {
            Some(&last) if last == ' ' || last == '\t' => {
                let room = start - last_start;
                let tail = if room >= 3 {
                    quote(last)
                } else if room == 2 {
                    format!("{last}=\n")
                } else {
                    format!("=\n{}", quote(last))
                };
                encoded.push(slice(start, len - 1) + &tail);
            }
            _ => encoded.push(slice(start, len)),
        }
    }
    if matches!(body.last(), Some(b'\r' | b'\n')) {
        encoded.push(String::new());
    }
    encoded.join("\n")
}

/// Returns the transfer encoding and encoded text of `content` as
/// `EmailMessage.set_content` chooses them (`7bit`, `8bit`,
/// `quoted-printable` or `base64`), with `\n` line ends.
pub fn encode_body(content: &str) -> (&'static str, String) {
    let bytes = content.as_bytes();
    let lines: Vec<&[u8]> = split_lines(bytes);
    let normal = |lines: &[&[u8]]| {
        let mut body = lines.join(&b'\n');
        body.push(b'\n');
        body
    };
    if lines.iter().map(|line| line.len()).max().unwrap_or(0) <= MAX_LINE {
        let body = String::from_utf8_lossy(&normal(&lines)).into_owned();
        return (if content.is_ascii() { "7bit" } else { "8bit" }, body);
    }
    let sniff = normal(&lines[..lines.len().min(10)]);
    let sniff_qp = quoted_printable(&sniff);
    let sniff_b64 = b64(&sniff).len() + 1;
    if sniff_qp.len() > sniff_b64 {
        let all = normal(&lines);
        let mut text = String::new();
        for chunk in all.chunks(MAX_LINE / 4 * 3) {
            text.push_str(&b64(chunk));
            text.push('\n');
        }
        ("base64", text)
    } else if lines.len() <= 10 {
        ("quoted-printable", sniff_qp)
    } else {
        ("quoted-printable", quoted_printable(&normal(&lines)))
    }
}

/// Splits `bytes` like Python's `bytes.splitlines()`.
fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                lines.push(&bytes[start..index]);
                start = index + 1;
            }
            b'\r' => {
                lines.push(&bytes[start..index]);
                if bytes.get(index + 1) == Some(&b'\n') {
                    index += 1;
                }
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    if start < bytes.len() {
        lines.push(&bytes[start..]);
    }
    lines
}

/// Formats header `name: value`, folded at spaces to 78 characters (or
/// encoded as an RFC 2047 word when not ASCII).
fn header(name: &str, value: &str) -> String {
    if !value.is_ascii() {
        return format!("{name}: =?utf-8?b?{}?=\r\n", b64(value.as_bytes()));
    }
    let mut out = format!("{name}:");
    let mut line_len = out.len();
    for (index, word) in value.split(' ').enumerate() {
        if index > 0 && line_len + 1 + word.len() > MAX_LINE {
            out.push_str("\r\n");
            line_len = 0;
        }
        out.push(' ');
        out.push_str(word);
        line_len += 1 + word.len();
    }
    out.push_str("\r\n");
    out
}

/// Returns the message of `record` from `from`, with CRLF line ends and dot
/// stuffing applied (Python `send_message`).
pub fn message(record: &DeliveryRecord, from: &str) -> String {
    let payload = &record.payload;
    let subject = format!(
        "Joseph {} {} {}",
        py_str(payload.get("kind")),
        py_str(payload.get("direction")),
        py_str(payload.get("instrument_id"))
    );
    let (encoding, body) = encode_body(&format_text(payload));
    let mut text = String::new();
    text.push_str(&header("Subject", &subject));
    text.push_str(&header("From", from));
    text.push_str(&header("To", &record.target));
    text.push_str(&header(
        "Message-ID",
        &format!("<{}@joseph.local>", record.delivery_id),
    ));
    text.push_str("Content-Type: text/plain; charset=\"utf-8\"\r\n");
    text.push_str(&format!("Content-Transfer-Encoding: {encoding}\r\n"));
    text.push_str("MIME-Version: 1.0\r\n\r\n");
    text.push_str(&body.replace('\n', "\r\n"));
    text
}

impl Smtp {
    /// Sends the formatted signal to the address in `record.target`.
    pub async fn send(&self, record: &DeliveryRecord) -> Result<(), DeliveryError> {
        let secrets: Vec<&str> = self.password.as_deref().into_iter().collect();
        match self.deliver(record).await {
            Ok(()) => Ok(()),
            Err(SmtpError::Refused(address, code, text)) => Err(DeliveryError::new(
                redact(
                    &format!(
                        "recipient refused: {}",
                        SmtpError::Refused(address, code, text).text()
                    ),
                    &secrets,
                ),
                false,
            )),
            Err(err) => Err(DeliveryError::new(
                format!("email transport error: {}", redact(&err.text(), &secrets)),
                true,
            )),
        }
    }

    /// Runs one SMTP session for `record`.
    async fn deliver(&self, record: &DeliveryRecord) -> Result<(), SmtpError> {
        let tcp =
            tokio::time::timeout(TIMEOUT, TcpStream::connect((self.host.as_str(), self.port)))
                .await
                .map_err(|_| SmtpError::Io("timed out".into()))??;
        let mut session = Session {
            stream: BufReader::new(Box::new(tcp)),
            features: Vec::new(),
            greeted: false,
            esmtp: false,
        };
        let (code, text) = session.reply().await?;
        if code != 220 {
            return Err(SmtpError::Reply("SMTPConnectError", code, text));
        }
        let outcome = self.transact(&mut session, record).await;
        // smtplib's context manager sends QUIT; its reply cannot undo a
        // message the server already accepted, so it is not checked.
        let _ = session.command("QUIT").await;
        outcome
    }

    /// Upgrades, logs in and sends `record` on an open `session`.
    async fn transact(
        &self,
        session: &mut Session,
        record: &DeliveryRecord,
    ) -> Result<(), SmtpError> {
        if self.starttls {
            session.greet(&self.local_hostname).await?;
            if session.feature("starttls").is_none() {
                return Err(SmtpError::Protocol(
                    "SMTPNotSupportedError",
                    "STARTTLS extension not supported by server.".into(),
                ));
            }
            let (code, text) = session.command("STARTTLS").await?;
            if code != 220 {
                return Err(SmtpError::Reply("SMTPResponseException", code, text));
            }
            let name = ServerName::try_from(self.host.clone())
                .map_err(|_| SmtpError::Io("invalid server name".into()))?;
            let placeholder: Box<dyn Stream> = Box::new(tokio::io::duplex(1).0);
            let plain = std::mem::replace(&mut session.stream, BufReader::new(placeholder));
            let tls = tokio::time::timeout(
                TIMEOUT,
                TlsConnector::from(self.tls.clone()).connect(name, plain.into_inner()),
            )
            .await
            .map_err(|_| SmtpError::Io("timed out".into()))??;
            session.stream = BufReader::new(Box::new(tls));
            session.greeted = false;
            session.features.clear();
        }
        if let (Some(user), Some(password)) = (&self.username, &self.password)
            && !user.is_empty()
            && !password.is_empty()
        {
            self.login(session, user, password).await?;
        }
        let message = message(record, &self.from);
        session.greet(&self.local_hostname).await?;
        let mut mail = format!("mail FROM:<{}>", self.from);
        if session.esmtp && session.feature("size").is_some() {
            mail.push_str(&format!(" size={}", message.len()));
        }
        let (code, text) = session.command(&mail).await?;
        if code != 250 {
            let _ = session.command("rset").await;
            return Err(SmtpError::Reply("SMTPSenderRefused", code, text));
        }
        let (code, text) = session
            .command(&format!("rcpt TO:<{}>", record.target))
            .await?;
        if !matches!(code, 250 | 251) {
            let _ = session.command("rset").await;
            return Err(SmtpError::Refused(record.target.clone(), code, text));
        }
        let (code, text) = session.command("data").await?;
        if code != 354 {
            return Err(SmtpError::Reply("SMTPDataError", code, text));
        }
        let mut data = String::new();
        for line in message.split("\r\n") {
            if line.starts_with('.') {
                data.push('.');
            }
            data.push_str(line);
            data.push_str("\r\n");
        }
        // The message ends with CRLF; drop the empty last split.
        data.truncate(data.len() - 2);
        data.push_str(".\r\n");
        let write = session.stream.get_mut().write_all(data.as_bytes());
        tokio::time::timeout(TIMEOUT, write)
            .await
            .map_err(|_| SmtpError::Io("timed out".into()))??;
        let (code, text) = session.reply().await?;
        if code != 250 {
            return Err(SmtpError::Reply("SMTPDataError", code, text));
        }
        Ok(())
    }

    /// Logs in with AUTH PLAIN, then AUTH LOGIN, as the server advertises.
    async fn login(
        &self,
        session: &mut Session,
        user: &str,
        password: &str,
    ) -> Result<(), SmtpError> {
        session.greet(&self.local_hostname).await?;
        let Some(advertised) = session.feature("auth").map(str::to_owned) else {
            return Err(SmtpError::Protocol(
                "SMTPNotSupportedError",
                "SMTP AUTH extension not supported by server.".into(),
            ));
        };
        let advertised: Vec<String> = advertised
            .split_whitespace()
            .map(str::to_ascii_uppercase)
            .collect();
        let mut last = None;
        for method in ["PLAIN", "LOGIN"] {
            if !advertised.iter().any(|name| name == method) {
                continue;
            }
            let (mut code, mut text) = if method == "PLAIN" {
                session
                    .command(&format!(
                        "AUTH PLAIN {}",
                        b64(format!("\0{user}\0{password}").as_bytes())
                    ))
                    .await?
            } else {
                session
                    .command(&format!("AUTH LOGIN {}", b64(user.as_bytes())))
                    .await?
            };
            if code == 334 {
                (code, text) = session.command(&b64(password.as_bytes())).await?;
            }
            if matches!(code, 235 | 503) {
                return Ok(());
            }
            last = Some(SmtpError::Reply("SMTPAuthenticationError", code, text));
        }
        Err(last.unwrap_or(SmtpError::Protocol(
            "SMTPException",
            "No suitable authentication method found.".into(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chooses and applies transfer encodings like `EmailMessage`.
    #[test]
    fn encodes_bodies_like_python() {
        assert_eq!(
            encode_body("Line one\nLine two"),
            ("7bit", "Line one\nLine two\n".to_owned())
        );
        assert_eq!(
            encode_body("Entrée café\nx"),
            ("8bit", "Entrée café\nx\n".to_owned())
        );
        assert_eq!(
            encode_body(&"a".repeat(90)),
            (
                "quoted-printable",
                format!("{}=\n{}\n", "a".repeat(77), "a".repeat(13))
            )
        );
        let (encoding, _) = encode_body(&"é".repeat(60));
        assert_eq!(encoding, "base64");
    }
}
