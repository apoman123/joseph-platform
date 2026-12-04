// SPDX-License-Identifier: AGPL-3.0-only
//! Blocking WebSocket client for the engines' JSON streams.

use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::Value;
use tungstenite::{Message, WebSocket};

/// Why a stream operation failed.
#[derive(Debug, thiserror::Error)]
pub enum WsError {
    /// The URL has no `ws://host:port` authority.
    #[error("unsupported WebSocket URL {0}")]
    Url(String),
    /// Connecting the TCP socket failed.
    #[error("connecting {url}: {source}")]
    Connect {
        /// WebSocket URL.
        url: String,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The WebSocket handshake or a frame failed.
    #[error("WebSocket: {0}")]
    Protocol(String),
    /// No frame arrived in time.
    #[error("no message within {0:?}")]
    Timeout(Duration),
    /// A text frame was not JSON.
    #[error("non-JSON frame: {0}")]
    Json(String),
    /// The server closed the stream.
    #[error("stream closed")]
    Closed,
}

/// A connected WebSocket.
#[derive(Debug)]
pub struct Stream {
    /// The socket.
    socket: WebSocket<TcpStream>,
}

impl Stream {
    /// Connects to the plain `ws://` URL `url`.
    ///
    /// # Errors
    ///
    /// Returns [`WsError`] when the connection or handshake fails (for
    /// example a refused upgrade).
    pub fn connect(url: &str) -> Result<Self, WsError> {
        let authority = url
            .strip_prefix("ws://")
            .and_then(|rest| rest.split(['/', '?']).next())
            .filter(|authority| !authority.is_empty())
            .ok_or_else(|| WsError::Url(url.to_owned()))?;
        let tcp = TcpStream::connect(authority).map_err(|source| WsError::Connect {
            url: url.to_owned(),
            source,
        })?;
        let (socket, _) =
            tungstenite::client(url, tcp).map_err(|err| WsError::Protocol(err.to_string()))?;
        Ok(Self { socket })
    }

    /// Sends `value` as a JSON text frame.
    ///
    /// # Errors
    ///
    /// Returns [`WsError::Protocol`] when the frame cannot be sent.
    pub fn send_json(&mut self, value: &Value) -> Result<(), WsError> {
        self.socket
            .send(Message::text(value.to_string()))
            .map_err(|err| WsError::Protocol(err.to_string()))
    }

    /// Returns the next JSON text frame, waiting at most `timeout`.
    ///
    /// # Errors
    ///
    /// Returns [`WsError::Timeout`], [`WsError::Closed`] or another error.
    pub fn recv_json(&mut self, timeout: Duration) -> Result<Value, WsError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(WsError::Timeout(timeout));
            }
            self.socket
                .get_mut()
                .set_read_timeout(Some(left))
                .map_err(|err| WsError::Protocol(err.to_string()))?;
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    return serde_json::from_str(text.as_str())
                        .map_err(|_| WsError::Json(text.to_string()));
                }
                Ok(Message::Close(_)) => return Err(WsError::Closed),
                Ok(_) => {}
                Err(tungstenite::Error::Io(err))
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(WsError::Timeout(timeout));
                }
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    return Err(WsError::Closed);
                }
                Err(err) => return Err(WsError::Protocol(err.to_string())),
            }
        }
    }

    /// Returns the first envelope whose `type` is `wanted`, waiting at most
    /// `timeout` in total.
    ///
    /// # Errors
    ///
    /// Returns the first receive error, including [`WsError::Timeout`].
    pub fn first_of_type(&mut self, wanted: &str, timeout: Duration) -> Result<Value, WsError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(WsError::Timeout(timeout));
            }
            let envelope = self.recv_json(left)?;
            if envelope["type"] == wanted {
                return Ok(envelope);
            }
        }
    }

    /// Closes the stream politely.
    pub fn close(mut self) {
        let _ = self.socket.close(None);
        let _ = self.socket.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that only plain `ws://` URLs with an authority are accepted.
    #[test]
    fn rejects_unsupported_urls() {
        assert!(matches!(
            Stream::connect("wss://example.test/x"),
            Err(WsError::Url(_))
        ));
        assert!(matches!(Stream::connect("ws:///x"), Err(WsError::Url(_))));
    }
}
