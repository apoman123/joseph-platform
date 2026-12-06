// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Shared harness of the alert tests: a recording HTTP mock for the
//! channel APIs, a local SMTP server with STARTTLS, and v1 services with an
//! alerts host. Nothing real is contacted.

#![allow(dead_code)]

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::any,
};
use joseph_market_core::Market;
use joseph_market_engine::{
    alerts::{AlertsHost, Senders, settings::AlertSettings},
    api::{V1, V1Options},
    demo::{self, DemoVenue},
};
use joseph_market_store::SqlStore;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

/// One request the mock received.
#[derive(Clone, Debug)]
pub struct Captured {
    /// HTTP method.
    pub method: String,
    /// Path and query.
    pub path: String,
    /// Headers, lowercase names.
    pub headers: BTreeMap<String, String>,
    /// Raw body.
    pub body: Vec<u8>,
}

impl Captured {
    /// Returns header `name`.
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    /// Returns the body as JSON.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// A scripted reply.
#[derive(Clone, Debug)]
pub struct Reply {
    /// Status.
    pub status: u16,
    /// Extra headers.
    pub headers: Vec<(&'static str, String)>,
    /// Body.
    pub body: String,
}

/// State of the HTTP mock.
#[derive(Default)]
struct MockState {
    /// Requests in arrival order.
    captured: Mutex<Vec<Captured>>,
    /// Replies to give, in order; then the default reply.
    replies: Mutex<VecDeque<Reply>>,
}

/// A recording HTTP server answering scripted replies.
pub struct Mock {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
    /// Shared state.
    state: Arc<MockState>,
}

/// Records a request and answers the next scripted reply.
async fn record(
    State(state): State<Arc<MockState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    state.captured.lock().unwrap().push(Captured {
        method: method.to_string(),
        path: uri.to_string(),
        headers: headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect(),
        body: body.to_vec(),
    });
    let reply = state.replies.lock().unwrap().pop_front().unwrap_or(Reply {
        status: 200,
        headers: Vec::new(),
        body: r#"{"ok":true,"messages":[{"id":"wamid.1"}]}"#.into(),
    });
    let mut response = (StatusCode::from_u16(reply.status).unwrap(), reply.body).into_response();
    for (name, value) in reply.headers {
        response
            .headers_mut()
            .insert(name, value.parse().unwrap());
    }
    response
}

impl Mock {
    /// Starts the mock on a loopback port.
    pub async fn start() -> Self {
        let state = Arc::new(MockState::default());
        let app = Router::new()
            .fallback(any(record))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { base, state }
    }

    /// Queues a reply with `status` and `body`.
    pub fn reply(&self, status: u16, body: &str) {
        self.reply_with(status, Vec::new(), body);
    }

    /// Queues a reply with `status`, `headers` and `body`.
    pub fn reply_with(&self, status: u16, headers: Vec<(&'static str, String)>, body: &str) {
        self.state.replies.lock().unwrap().push_back(Reply {
            status,
            headers,
            body: body.into(),
        });
    }

    /// Returns and clears the requests received so far.
    pub fn take(&self) -> Vec<Captured> {
        std::mem::take(&mut *self.state.captured.lock().unwrap())
    }
}

/// Returns the command that starts the Market service's Python, or None
/// (failing under `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) without one.
pub fn python_worker() -> Option<Vec<String>> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = root.join("joseph-market-engine");
    let venv = project.join(".venv/bin/python");
    if venv.is_file() {
        return Some(vec![
            "env".into(),
            format!("PYTHONPATH={}", project.join("src").display()),
            venv.display().to_string(),
        ]);
    }
    if std::process::Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return Some(vec![
            "uv".into(),
            "run".into(),
            "--frozen".into(),
            "--project".into(),
            project.display().to_string(),
            "python".into(),
        ]);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a synced joseph-market-engine/.venv is required for the alert tests"
    );
    eprintln!("skipping: no Market Python environment");
    None
}

/// Returns an in-memory SQLite store with every table.
pub async fn memory_store() -> Arc<SqlStore> {
    let store = SqlStore::connect("sqlite://").await.unwrap();
    store.migrate().await.unwrap();
    Arc::new(store)
}

/// Returns v1 services on the DEMO venue with an alerts host of `senders`
/// on `store`, read at `clock`.
pub fn services(
    store: Arc<SqlStore>,
    senders: Senders,
    clock: Arc<dyn joseph_market_core::Clock>,
) -> Arc<V1> {
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let host = AlertsHost::with_senders(AlertSettings::default(), store, senders).unwrap();
    V1::new(
        Market::new(venue, clock.clone()),
        clock,
        V1Options {
            alerts: Some(host),
            ..V1Options::default()
        },
    )
}

/// A self-signed `localhost` certificate and the roots that trust it.
pub struct TestCert {
    /// Server configuration presenting the certificate.
    pub server: Arc<ServerConfig>,
    /// Client roots trusting it.
    pub roots: RootCertStore,
}

impl TestCert {
    /// Generates a fresh certificate for `localhost`.
    pub fn localhost() -> Self {
        let certified = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert: CertificateDer<'static> = certified.cert.der().clone();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            certified.key_pair.serialize_der(),
        ));
        #[allow(deprecated)]
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let server = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert).unwrap();
        Self {
            server: Arc::new(server),
            roots,
        }
    }
}

/// Behavior of the SMTP mock.
#[derive(Clone)]
pub struct SmtpScript {
    /// Whether EHLO advertises STARTTLS.
    pub starttls: bool,
    /// AUTH mechanisms advertised after TLS.
    pub auth: &'static str,
    /// Reply to RCPT TO.
    pub rcpt: &'static str,
}

impl Default for SmtpScript {
    /// Returns a server that accepts everything.
    fn default() -> Self {
        Self {
            starttls: true,
            auth: "PLAIN LOGIN",
            rcpt: "250 2.1.5 OK",
        }
    }
}

/// What the SMTP mock saw.
#[derive(Default)]
pub struct SmtpLog {
    /// Commands in order (AUTH payloads included), DATA excluded.
    pub commands: Vec<String>,
    /// Messages received after DATA, dot-unstuffed.
    pub messages: Vec<String>,
}

/// Plain or TLS connection of the SMTP mock.
trait Conn: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Conn for T {}

/// A local SMTP server with STARTTLS.
pub struct SmtpMock {
    /// Port on 127.0.0.1.
    pub port: u16,
    /// Commands and messages received.
    pub log: Arc<Mutex<SmtpLog>>,
}

impl SmtpMock {
    /// Starts the server with `script`, presenting `cert` after STARTTLS.
    pub async fn start(script: SmtpScript, cert: &TestCert) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(SmtpLog::default()));
        let acceptor = TlsAcceptor::from(cert.server.clone());
        let shared = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                let (script, acceptor, log) = (script.clone(), acceptor.clone(), shared.clone());
                tokio::spawn(async move {
                    let _ = session(Box::new(socket), script, acceptor, log).await;
                });
            }
        });
        Self { port, log }
    }
}

/// Serves one SMTP session.
async fn session(
    socket: Box<dyn Conn>,
    script: SmtpScript,
    acceptor: TlsAcceptor,
    log: Arc<Mutex<SmtpLog>>,
) -> std::io::Result<()> {
    let mut stream = BufReader::new(socket);
    stream.get_mut().write_all(b"220 mock ESMTP\r\n").await?;
    let mut tls = false;
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let command = line.trim_end().to_owned();
        log.lock().unwrap().commands.push(command.clone());
        let upper = command.to_ascii_uppercase();
        let reply: String = if upper.starts_with("EHLO") {
            let mut reply = String::from("250-mock\r\n250-SIZE 1000000\r\n");
            if script.starttls && !tls {
                reply.push_str("250-STARTTLS\r\n");
            }
            if tls || !script.starttls {
                reply.push_str(&format!("250-AUTH {}\r\n", script.auth));
            }
            reply.push_str("250 8BITMIME\r\n");
            reply
        } else if upper == "STARTTLS" {
            stream.get_mut().write_all(b"220 ready\r\n").await?;
            let plain = stream.into_inner();
            let secured = acceptor.accept(plain).await?;
            stream = BufReader::new(Box::new(secured));
            tls = true;
            continue;
        } else if upper.starts_with("AUTH PLAIN") {
            "235 2.7.0 accepted\r\n".into()
        } else if upper.starts_with("AUTH LOGIN") {
            "334 UGFzc3dvcmQ6\r\n".into()
        } else if upper.starts_with("MAIL FROM") {
            "250 OK\r\n".into()
        } else if upper.starts_with("RCPT TO") {
            format!("{}\r\n", script.rcpt)
        } else if upper == "DATA" {
            stream.get_mut().write_all(b"354 go\r\n").await?;
            let mut message = String::new();
            loop {
                let mut data = String::new();
                stream.read_line(&mut data).await?;
                if data == ".\r\n" {
                    break;
                }
                message.push_str(data.strip_prefix('.').unwrap_or(&data));
            }
            log.lock().unwrap().messages.push(message);
            "250 2.0.0 queued\r\n".into()
        } else if upper == "QUIT" {
            stream.get_mut().write_all(b"221 bye\r\n").await?;
            return Ok(());
        } else if upper == "RSET" {
            "250 OK\r\n".into()
        } else {
            // The base64 password after AUTH LOGIN.
            "235 2.7.0 accepted\r\n".into()
        };
        stream.get_mut().write_all(reply.as_bytes()).await?;
    }
}
