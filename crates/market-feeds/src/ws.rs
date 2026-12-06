// SPDX-License-Identifier: MIT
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

/// A data frame received from a venue.
pub(crate) enum Frame {
    /// UTF-8 text frame.
    Text(String),
    /// Binary frame, such as a Protocol Buffers push.
    Binary(Vec<u8>),
}

/// Text and binary frames from one venue connection, ending when the venue closes it.
pub(crate) type Frames = Pin<Box<dyn Stream<Item = Result<Frame, MarketError>> + Send>>;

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

/// Connects to `channel` as `open_frames` does and returns only its text frames.
pub(crate) async fn open(channel: Channel) -> Result<TextFrames, MarketError> {
    open_text(channel, MAX_MESSAGE_BYTES, Vec::new()).await
}

/// Connects to `channel` accepting messages of up to `max_bytes`, sends its
/// subscription and then each of `more` (venues that take one channel per
/// request), and returns only its text frames. Full order-book snapshots of
/// deep books (Coinbase, Lighter) need more than the default bound.
pub(crate) async fn open_text(
    channel: Channel,
    max_bytes: usize,
    more: Vec<String>,
) -> Result<TextFrames, MarketError> {
    let frames = connect(channel, max_bytes, more).await?;
    Ok(Box::pin(frames.filter_map(|frame| async move {
        match frame {
            Ok(Frame::Text(text)) => Some(Ok(text)),
            Ok(Frame::Binary(_)) => None,
            Err(err) => Some(Err(err)),
        }
    })))
}

/// Connects to `channel`, sends its subscription and returns its text and
/// binary frames. Handshake throttles (HTTP 429 or 418) return RateLimited
/// and other connection failures return Unavailable. The stream answers
/// protocol pings, sends the keepalive and yields Disconnected on silence or
/// a read error. Dropping the stream closes the socket.
pub(crate) async fn open_frames(channel: Channel) -> Result<Frames, MarketError> {
    connect(channel, MAX_MESSAGE_BYTES, Vec::new()).await
}

/// Connects to `channel` with messages of up to `max_bytes`, sends its
/// subscription followed by `more`, and returns its frames as `open_frames` does.
async fn connect(
    channel: Channel,
    max_bytes: usize,
    more: Vec<String>,
) -> Result<Frames, MarketError> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(max_bytes))
        .max_frame_size(Some(max_bytes));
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
    for text in channel.subscribe.into_iter().chain(more) {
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
                Message::Text(raw) => yield Frame::Text(raw.as_str().to_owned()),
                Message::Binary(raw) => yield Frame::Binary(raw.to_vec()),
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
