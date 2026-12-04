// SPDX-License-Identifier: AGPL-3.0-only
//! Bounded WebSocket text streams shared by the venue adapters.

use crate::http::REQUEST_TIMEOUT;
use futures_util::{SinkExt, Stream, StreamExt};
use joseph_market_core::MarketError;
use std::{future::pending, pin::Pin, time::Duration};
use tokio::time::{Instant, Interval, interval_at, timeout};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Error as WsError, Message, protocol::WebSocketConfig},
};

/// Largest WebSocket message or frame accepted from a venue.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// Text frames from one venue connection, ending when the venue closes it.
pub(crate) type TextFrames = Pin<Box<dyn Stream<Item = Result<String, MarketError>> + Send>>;

/// Connection parameters for one public venue channel.
pub(crate) struct Channel {
    /// Full `ws://` or `wss://` URL.
    pub url: String,
    /// Optional subscription text sent right after the handshake.
    pub subscribe: Option<String>,
    /// Optional application heartbeat text and the period between sends.
    pub keepalive: Option<(&'static str, Duration)>,
    /// Longest silence tolerated before the stream reports a disconnect.
    pub idle: Duration,
}

/// Connects to `channel`, sends its subscription and returns its text frames.
/// Handshake throttles (HTTP 429 or 418) return RateLimited and other
/// connection failures return Unavailable. The stream answers protocol pings,
/// sends the keepalive and yields Disconnected on silence or a read error.
/// Dropping the stream closes the socket.
pub(crate) async fn open(channel: Channel) -> Result<TextFrames, MarketError> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut socket, _) = timeout(
        REQUEST_TIMEOUT,
        connect_async_with_config(channel.url.as_str(), Some(config), false),
    )
    .await
    .map_err(|_| MarketError::Unavailable)?
    .map_err(|err| {
        if let WsError::Http(ref response) = err
            && matches!(response.status().as_u16(), 418 | 429)
        {
            return MarketError::RateLimited;
        }
        MarketError::Unavailable
    })?;
    if let Some(text) = channel.subscribe {
        timeout(REQUEST_TIMEOUT, socket.send(Message::text(text)))
            .await
            .map_err(|_| MarketError::Unavailable)?
            .map_err(|_| MarketError::Unavailable)?;
    }
    let mut keepalive = channel
        .keepalive
        .map(|(text, period)| (text, interval_at(Instant::now() + period, period)));
    let idle = channel.idle;
    Ok(Box::pin(async_stream::try_stream! {
        loop {
            let (frame, heartbeat) = tokio::select! {
                frame = timeout(idle, socket.next()) => (Some(frame), None),
                text = next_keepalive(&mut keepalive) => (None, Some(text)),
            };
            if let Some(text) = heartbeat {
                timeout(REQUEST_TIMEOUT, socket.send(Message::text(text))).await
                    .map_err(|_| MarketError::Disconnected)?
                    .map_err(|_| MarketError::Disconnected)?;
            }
            let Some(frame) = frame else {
                continue;
            };
            let Some(frame) = frame.map_err(|_| MarketError::Disconnected)? else {
                break;
            };
            match frame.map_err(|_| MarketError::Disconnected)? {
                Message::Text(raw) => yield raw.as_str().to_owned(),
                Message::Ping(_) => {
                    // Tungstenite already queued the pong; flush it even if data are idle.
                    timeout(REQUEST_TIMEOUT, socket.flush()).await
                        .map_err(|_| MarketError::Disconnected)?
                        .map_err(|_| MarketError::Disconnected)?;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    }))
}

/// Waits for the next tick of the optional `keepalive` and returns its text.
/// Never completes when the channel has no keepalive.
async fn next_keepalive(keepalive: &mut Option<(&'static str, Interval)>) -> &'static str {
    match keepalive {
        Some((text, ticker)) => {
            ticker.tick().await;
            text
        }
        None => pending().await,
    }
}
