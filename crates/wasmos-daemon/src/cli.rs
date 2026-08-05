//! G3 — CLI-side helpers backing `wasmos-daemon issue-token` and
//! `wasmos-daemon revoke-token`.
//!
//! These subcommands run as a SEPARATE process from the daemon (the
//! same operator's shell). Capability-authority persists its grant
//! store as an in-memory SQLite handle inside the daemon, so a
//! separate process cannot share state on disk. The CLI therefore
//! speaks HTTP over the same Unix socket the daemon vends its
//! procedure surface on, POSTing to
//! `POST /procedures/wasmos.capabilities.grant` (respectively
//! `wasmos.capabilities.revoke`). That reuses the exact CALL surface
//! the runtime uses — no shell-out, no re-implementation.
//!
//! # How the CLI authenticates
//!
//! Bearer tokens are grant-ids and every non-health endpoint on the
//! daemon requires one. Chicken-and-egg: the CLI mints tokens, but
//! needs a token to mint one. The daemon resolves this by
//! provisioning a boot-time "bootstrap admin" grant at
//! [`crate::server::serve`] boot, writing the resulting grant-id to
//! [`crate::paths::default_bootstrap_token_path`] chmod 0600. The
//! CLI reads that file (or accepts `--token` / `$WASMOS_TOKEN` for
//! operators who prefer to pass it explicitly) and uses it as the
//! bearer for the `grant` / `revoke` calls.
//!
//! Since the bootstrap file lives under the same 0700 XDG runtime
//! directory the socket lives in, "possession of the file" is
//! equivalent to "possession of the socket" — Unix filesystem perms
//! are the outer boundary; the token is the inner handoff to the
//! authority's grant model.
//!
//! # Wire format
//!
//! Handwritten HTTP/1.1 over a `tokio::net::UnixStream`. The daemon's
//! axum router speaks HTTP/1.1 too and the requests are tiny
//! (single-shot POST, small JSON body, small JSON response), so a
//! full hyper client would add machinery without buying anything.

use std::path::{Path, PathBuf};

use serde_json::{json, Value as JsonValue};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// Environment variable that overrides both the `--token` flag and
/// the bootstrap-token file. Matches the historical daemon's
/// `WASMOS_TOKEN` convention operators already scripted against
/// (`export WASMOS_TOKEN=$(wasmos-daemon issue-token ...)`).
pub const TOKEN_ENV_VAR: &str = "WASMOS_TOKEN";

/// Resolution outcome for the operator-supplied bearer token.
/// Ordered `explicit > env > bootstrap-file`; the daemon writes the
/// bootstrap file at boot so a fresh install works with zero prior
/// `export`.
#[derive(Debug)]
pub struct TokenSource {
    /// The bearer token itself, ready to drop into an
    /// `Authorization: Bearer <token>` header.
    pub token: String,
    /// Where the token came from — surfaced in `--verbose` logs so
    /// an operator can see whether the CLI is using the boot file
    /// or their env var without a follow-up debug run.
    pub origin: &'static str,
}

/// Resolve the bearer token operators want to authenticate as.
///
/// Precedence: `explicit` arg (CLI `--token TOKEN`) > `$WASMOS_TOKEN`
/// > file at `bootstrap_path`. Returns an error only when none of
/// the three yield a value — an unreadable bootstrap file (missing,
/// wrong perms) is a soft-fail so the higher-precedence sources
/// win when they can.
///
/// # Errors
///
/// [`std::io::Error`] with `NotFound` when no source provided a
/// token — the caller surfaces this to stderr with a hint about
/// starting the daemon first.
pub fn resolve_token(
    explicit: Option<&str>,
    bootstrap_path: &Path,
) -> std::io::Result<TokenSource> {
    if let Some(t) = explicit {
        let t = t.trim();
        if !t.is_empty() {
            return Ok(TokenSource {
                token: t.to_string(),
                origin: "--token",
            });
        }
    }
    if let Ok(v) = std::env::var(TOKEN_ENV_VAR) {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return Ok(TokenSource {
                token: v,
                origin: TOKEN_ENV_VAR,
            });
        }
    }
    match std::fs::read_to_string(bootstrap_path) {
        Ok(s) => {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!(
                        "bootstrap token file at {} is empty; \
                         supply --token or start the daemon first",
                        bootstrap_path.display()
                    ),
                ));
            }
            Ok(TokenSource {
                token: trimmed,
                origin: "bootstrap-file",
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "no --token, no ${TOKEN_ENV_VAR}, and no bootstrap file at {}; \
                     start the daemon first",
                    bootstrap_path.display()
                ),
            ))
        }
        Err(e) => Err(e),
    }
}

/// One-shot HTTP/1.1 POST over a Unix socket. Sends
/// `POST <path> HTTP/1.1` with a `Content-Type: application/json`
/// body + `Authorization: Bearer <token>`, reads the response, and
/// returns `(status, body)`. Panics-free: every I/O + parse error
/// surfaces as [`std::io::Error`].
///
/// # Wire shape
///
/// The daemon's axum router terminates HTTP/1.1 over the Unix
/// socket — the same shape a `curl --unix-socket $SOCK ...`
/// invocation produces. This helper omits `Host:` (axum accepts a
/// missing Host on HTTP/1.1) and does NOT send `Connection: close`;
/// the daemon closes after the response body when it sees a single
/// request without pipelining. `Content-Length` is stamped
/// explicitly so the daemon can frame the body without waiting for
/// EOF.
///
/// # Errors
///
/// [`std::io::Error`] on connect / write / read failures, malformed
/// status lines, or non-`Content-Length`-framed responses.
pub async fn post_json_unix(
    socket: &Path,
    path: &str,
    token: &str,
    body: &JsonValue,
) -> std::io::Result<(u16, JsonValue)> {
    let body_bytes = serde_json::to_vec(body)?;
    let req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: localhost\r\n\
         Content-Type: application/json\r\n\
         Authorization: Bearer {token}\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\
         \r\n",
        len = body_bytes.len(),
    );
    let mut stream = UnixStream::connect(socket).await.map_err(|e| {
        std::io::Error::new(
            e.kind(),
            format!("connect {}: {e}", socket.display()),
        )
    })?;
    stream.write_all(req.as_bytes()).await?;
    stream.write_all(&body_bytes).await?;
    stream.flush().await?;
    // `Connection: close` above tells the daemon to hang up after
    // the response body; reading to EOF captures the full response
    // without needing chunked-transfer parsing.
    let mut raw = Vec::with_capacity(1024);
    stream.read_to_end(&mut raw).await?;
    parse_http_response(&raw)
}

/// Parse an HTTP/1.1 response into `(status, body_json)`. Handles
/// `Content-Length` framing; every daemon response is JSON with a
/// stamped `Content-Length`, so the parser deliberately does not
/// handle chunked transfer encoding — the daemon never emits it.
///
/// # Errors
///
/// [`std::io::Error`] on malformed status line, missing header
/// terminator, or unparseable JSON body.
fn parse_http_response(raw: &[u8]) -> std::io::Result<(u16, JsonValue)> {
    // Split at the first \r\n\r\n. Anything before is status +
    // headers; anything after is body. Two-byte lookbehind so we
    // don't false-positive on a payload that happens to contain
    // \r\n\r\n after the header terminator (bodies are JSON without
    // \r\n in them; even so, `split_once` on the first hit is
    // correct).
    let split_at = find_double_crlf(raw).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "malformed HTTP response (no CRLF CRLF header terminator)",
        )
    })?;
    let (head, rest) = raw.split_at(split_at);
    let body_bytes = &rest[4..]; // skip past \r\n\r\n
    let head_str = std::str::from_utf8(head).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("non-UTF-8 header block: {e}"),
        )
    })?;
    let status_line = head_str.lines().next().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "empty HTTP response",
        )
    })?;
    // Status line: `HTTP/1.1 <code> <reason>`. Split on whitespace
    // and take the middle token.
    let mut parts = status_line.split_whitespace();
    parts.next().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "no HTTP version token")
    })?;
    let code: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("unparseable status line: {status_line}"),
            )
        })?;
    // Body — every daemon response is JSON. Empty body is a
    // legitimate shape only when the response carried an
    // application-level failure envelope; the JSON parse must
    // succeed either way.
    let body: JsonValue = if body_bytes.is_empty() {
        JsonValue::Null
    } else {
        serde_json::from_slice(body_bytes).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "non-JSON body ({e}): {}",
                    String::from_utf8_lossy(body_bytes)
                ),
            )
        })?
    };
    Ok((code, body))
}

fn find_double_crlf(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n")
}

/// High-level: mint a grant via
/// `POST /procedures/wasmos.capabilities.grant`. The daemon dispatches
/// through the authority's own CALL handler, so the returned
/// `grant_id` is the same string
/// [`wasmos_capability_authority::procedures::dispatch`] would
/// hand back on an in-process call.
///
/// # Errors
///
/// [`std::io::Error`] on transport failure or when the daemon
/// returned a non-2xx response — the daemon's `{"error": {...}}`
/// envelope surfaces verbatim as the error message.
pub async fn issue_grant(
    socket: &Path,
    token: &str,
    principal_wire: &str,
    capability: &str,
    ttl_secs: Option<u64>,
) -> std::io::Result<String> {
    let mut args = vec![
        json!(principal_wire),
        json!(capability),
        json!("[]"),
    ];
    if let Some(ttl) = ttl_secs {
        // `wasmos.capabilities.grant` accepts ttl as u32 (or its
        // string form). Serialize as a JSON number so the daemon's
        // json_to_value picks the tightest integer variant.
        args.push(json!(ttl));
    }
    let body = json!({ "args": args });
    let (status, body) = post_json_unix(
        socket,
        "/procedures/wasmos.capabilities.grant",
        token,
        &body,
    )
    .await?;
    if status != 200 {
        return Err(std::io::Error::other(format!(
            "issue-token: daemon returned HTTP {status}: {body}"
        )));
    }
    // `grant(...)` returns Rows(vec![String(id)]); the daemon's
    // procedure_result_to_json renders that as `{"ok": ["<uuid>"]}`.
    body.get("ok")
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            std::io::Error::other(format!(
                "issue-token: unexpected response shape: {body}"
            ))
        })
}

/// High-level: revoke a grant via
/// `POST /procedures/wasmos.capabilities.revoke`. Success surfaces
/// as a 200 with an empty `ok` envelope.
///
/// # Errors
///
/// [`std::io::Error`] on transport failure or non-2xx response.
pub async fn revoke_grant(
    socket: &Path,
    token: &str,
    grant_id: &str,
) -> std::io::Result<()> {
    let body = json!({ "args": [grant_id] });
    let (status, body) = post_json_unix(
        socket,
        "/procedures/wasmos.capabilities.revoke",
        token,
        &body,
    )
    .await?;
    if status != 200 {
        return Err(std::io::Error::other(format!(
            "revoke-token: daemon returned HTTP {status}: {body}"
        )));
    }
    Ok(())
}

/// Resolve the socket path the CLI subcommands connect to. Same
/// precedence as [`crate::server::resolve_socket_path`] — env var,
/// then explicit arg, then XDG default. Kept in this module so the
/// CLI resolution doesn't depend on the server-side symbol vector
/// (unrelated concerns).
#[must_use]
pub fn resolve_cli_socket(explicit: Option<PathBuf>) -> PathBuf {
    crate::server::resolve_socket_path(explicit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_http_response_extracts_status_and_body() {
        let raw = b"HTTP/1.1 200 OK\r\n\
                    Content-Type: application/json\r\n\
                    Content-Length: 15\r\n\
                    \r\n\
                    {\"ok\":\"hello\"}";
        let (code, body) = parse_http_response(raw).unwrap();
        assert_eq!(code, 200);
        assert_eq!(body, json!({"ok": "hello"}));
    }

    #[test]
    fn parse_http_response_handles_empty_body() {
        let raw = b"HTTP/1.1 204 No Content\r\n\
                    Content-Length: 0\r\n\
                    \r\n";
        let (code, body) = parse_http_response(raw).unwrap();
        assert_eq!(code, 204);
        assert_eq!(body, JsonValue::Null);
    }

    #[test]
    fn parse_http_response_reports_missing_terminator() {
        let raw = b"HTTP/1.1 200 OK\r\nno terminator";
        assert!(parse_http_response(raw).is_err());
    }

    #[test]
    fn resolve_token_prefers_explicit() {
        let tmp = std::env::temp_dir().join("wasmos-daemon-cli-test-explicit");
        let out = resolve_token(Some("explicit-token"), &tmp).unwrap();
        assert_eq!(out.token, "explicit-token");
        assert_eq!(out.origin, "--token");
    }

    #[test]
    fn resolve_token_falls_back_to_bootstrap_file() {
        let dir = std::env::temp_dir();
        let file = dir.join(format!(
            "wasmos-daemon-cli-test-boot-{}",
            std::process::id()
        ));
        std::fs::write(&file, "bootstrap-token-value\n").unwrap();
        // Unset any inherited env var so this test is deterministic.
        std::env::remove_var(TOKEN_ENV_VAR);
        let out = resolve_token(None, &file).unwrap();
        assert_eq!(out.token, "bootstrap-token-value");
        assert_eq!(out.origin, "bootstrap-file");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn resolve_token_reports_not_found_when_all_sources_empty() {
        let missing = std::env::temp_dir().join(format!(
            "wasmos-daemon-cli-test-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::env::remove_var(TOKEN_ENV_VAR);
        let err = resolve_token(None, &missing).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }
}
