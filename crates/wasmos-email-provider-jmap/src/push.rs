//! JMAP push via EventSource (RFC 8620 §7).
//!
//! The adapter opens an HTTP connection to the JMAP push URL and
//! parses `text/event-stream` lines as they arrive. Events of type
//! `state` carry a new state cookie per account + per data type;
//! the adapter translates those into `ProviderChange` entries the
//! canonical engine consumes.

use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, Method};
use tokio::sync::mpsc;

use wasmos_email_http::AuthorizedHttpsClient;
use wasmos_email_provider_trait::ProviderChange;

/// One parsed Server-Sent Event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    /// `event: <name>` field, if any.
    pub event: Option<String>,
    /// `id: <id>` field, if any.
    pub id: Option<String>,
    /// The `data:` payload, joined across continuation lines.
    pub data: String,
}

/// Parse a buffer of SSE text into events. Follows WHATWG's
/// "event stream format": a blank line delimits events, each
/// non-blank line is `field: value`.
pub fn parse_sse(buf: &str) -> Vec<SseEvent> {
    let mut out = Vec::new();
    let mut current = SseEvent::default();
    for line in buf.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if !current.data.is_empty() || current.event.is_some() || current.id.is_some() {
                out.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix(':') {
            // Comment line (`: something`).
            let _ = rest;
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let value = value.strip_prefix(' ').unwrap_or(value);
            match name {
                "event" => current.event = Some(value.to_owned()),
                "id" => current.id = Some(value.to_owned()),
                "data" => {
                    if !current.data.is_empty() {
                        current.data.push('\n');
                    }
                    current.data.push_str(value);
                }
                _ => {}
            }
        }
    }
    if !current.data.is_empty() || current.event.is_some() || current.id.is_some() {
        out.push(current);
    }
    out
}

/// Simple SSE-driven push loop. Opens an HTTP long-poll to the
/// push URL; each received event is parsed; each `state` event
/// is translated into a single `ProviderChange::MessageAdded`
/// (richer translation lives with the canonical engine).
pub async fn stream_push(
    client: Arc<AuthorizedHttpsClient>,
    push_url: &str,
    sender: mpsc::Sender<ProviderChange>,
) -> Result<(), wasmos_email_http::HttpError> {
    let resp = client
        .send(
            Method::GET,
            push_url.parse().unwrap(),
            HeaderMap::new(),
            Bytes::new(),
        )
        .await?;
    let body = std::str::from_utf8(&resp.body).unwrap_or("");
    for event in parse_sse(body) {
        if event.event.as_deref() == Some("state") {
            let id = event
                .id
                .unwrap_or_else(|| event.data.clone())
                .into();
            let _ = sender
                .send(ProviderChange::MessageAdded { id })
                .await;
        }
    }
    Ok(())
}

/// Continuous push driver. Reconnects after a drop with
/// exponential backoff. Terminates only when `stop` returns true
/// (checked between connections) or the sender channel is closed.
pub async fn run_push_loop<F>(
    client: Arc<AuthorizedHttpsClient>,
    push_url: String,
    sender: mpsc::Sender<ProviderChange>,
    mut stop: F,
) where
    F: FnMut() -> bool + Send,
{
    use std::time::Duration;
    let mut attempt: u32 = 0;
    loop {
        if stop() || sender.is_closed() {
            return;
        }
        match stream_push(client.clone(), &push_url, sender.clone()).await {
            Ok(()) => {
                attempt = 0;
            }
            Err(_e) => {
                let delay_ms = (100u64).saturating_mul(1u64 << attempt.min(8));
                tokio::time::sleep(Duration::from_millis(delay_ms.min(30_000))).await;
                attempt = attempt.saturating_add(1);
            }
        }
    }
}
