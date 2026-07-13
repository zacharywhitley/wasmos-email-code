//! Library surface for `tegmentumctl`.
//!
//! The binary in `main.rs` is a thin clap-driven CLI wrapper on top
//! of these helpers. Splitting them out lets the offline pieces
//! (`whoami` decode + rendering) be unit-tested without spinning up
//! a daemon, and gives future TUIs a reuse target.

use std::fmt::Write;

use tegmentum_daemon::token;
use tegmentum_rpc_codec::{DaemonStatus, SessionSummary};

/// The `whoami` view of a token: verified-shape claims plus a
/// disclaimer that the signature was not checked. Kept as a struct
/// (rather than a print-and-forget function) so tests can assert on
/// the parsed values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhoAmI {
    /// Session name the token binds to.
    pub session: String,
    /// Scopes granted by the token, in the order they appear.
    pub scopes: Vec<String>,
    /// Unix seconds the token stops being valid.
    pub exp: u64,
    /// 16-byte token id, rendered lowercase hex.
    pub jti_hex: String,
}

/// Errors from the offline decode path.
#[derive(Debug)]
pub enum WhoAmIError {
    /// `$TEGMENTUM_TOKEN` is unset or empty.
    NoToken,
    /// The token bytes didn't parse.
    Decode(token::TokenError),
}

impl std::fmt::Display for WhoAmIError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WhoAmIError::NoToken => write!(
                f,
                "TEGMENTUM_TOKEN is not set. Mint one with `tegmentum-daemon issue-token`."
            ),
            WhoAmIError::Decode(e) => write!(f, "decode token: {e}"),
        }
    }
}

impl std::error::Error for WhoAmIError {}

/// Decode a token string into a `WhoAmI`. Does not verify the
/// signature — the caller almost certainly doesn't have access to the
/// daemon's secret file. The renderer includes a warning to that
/// effect.
pub fn whoami_from_token(token_str: &str) -> Result<WhoAmI, WhoAmIError> {
    let claims = token::decode_claims_unverified(token_str)
        .map_err(WhoAmIError::Decode)?;
    Ok(WhoAmI {
        session: claims.session,
        scopes: claims.scopes,
        exp: claims.exp,
        jti_hex: hex_lower(&claims.jti),
    })
}

/// Pull `$TEGMENTUM_TOKEN` and run `whoami_from_token` on it.
pub fn whoami_from_env() -> Result<WhoAmI, WhoAmIError> {
    let raw = std::env::var("TEGMENTUM_TOKEN").ok().filter(|s| !s.is_empty());
    let raw = raw.ok_or(WhoAmIError::NoToken)?;
    whoami_from_token(&raw)
}

/// Render a `WhoAmI` for stdout. Starts with a warning so an operator
/// scanning the output can't miss the "we didn't verify this" caveat.
pub fn render_whoami(w: &WhoAmI) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "warning: token signature was NOT verified — display only."
    );
    let _ = writeln!(out, "session: {}", w.session);
    if w.scopes.is_empty() {
        let _ = writeln!(out, "scopes:  (none)");
    } else {
        let _ = writeln!(out, "scopes:  {}", w.scopes.join(", "));
    }
    let _ = writeln!(out, "exp:     {} (unix seconds)", w.exp);
    let _ = writeln!(out, "jti:     {}", w.jti_hex);
    out
}

/// Render a `list-sessions` table. Deterministic column widths would
/// need a first pass; MVP is a simple padded layout that fits typical
/// name lengths.
pub fn render_sessions(list: &[SessionSummary]) -> String {
    let mut out = String::new();
    if list.is_empty() {
        let _ = writeln!(out, "(no active sessions)");
        return out;
    }
    let name_w = list.iter().map(|s| s.name.len()).max().unwrap_or(4).max(4);
    let _ = writeln!(
        out,
        "{:<name_w$}  {:>8}  {:>10}  {:>9}",
        "NAME", "RUNTIMES", "COMPONENTS", "INSTANCES",
        name_w = name_w
    );
    for s in list {
        let _ = writeln!(
            out,
            "{:<name_w$}  {:>8}  {:>10}  {:>9}",
            s.name, s.runtimes, s.components, s.instances,
            name_w = name_w
        );
    }
    out
}

/// Render a single-session inspect view.
pub fn render_session_inspect(s: &SessionSummary) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "name:       {}", s.name);
    let _ = writeln!(out, "runtimes:   {}", s.runtimes);
    let _ = writeln!(out, "components: {}", s.components);
    let _ = writeln!(out, "instances:  {}", s.instances);
    out
}

/// Render a `status` block.
pub fn render_status(s: &DaemonStatus) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "daemon-version:  {}", s.daemon_version);
    let _ = writeln!(out, "session-count:   {}", s.session_count);
    let _ = writeln!(out, "uptime-seconds:  {}", s.uptime_seconds);
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tegmentum_daemon::token::{Claims, sign};

    #[test]
    fn whoami_decodes_without_verifying() {
        let claims = Claims {
            session: "dave".into(),
            scopes: vec!["admin".into(), "invoke".into()],
            exp: 4_000_000_000,
            jti: [0xab; 16],
        };
        let token = sign(&claims, &[0x22u8; 32]);
        let w = whoami_from_token(&token).unwrap();
        assert_eq!(w.session, "dave");
        assert_eq!(w.scopes, vec!["admin", "invoke"]);
        assert_eq!(w.exp, 4_000_000_000);
        assert_eq!(w.jti_hex, "abababababababababababababababab");
    }

    #[test]
    fn whoami_renders_warning_and_fields() {
        let w = WhoAmI {
            session: "eve".into(),
            scopes: vec!["admin".into()],
            exp: 12345,
            jti_hex: "01020304050607080910111213141516".into(),
        };
        let rendered = render_whoami(&w);
        assert!(rendered.contains("NOT verified"));
        assert!(rendered.contains("eve"));
        assert!(rendered.contains("admin"));
        assert!(rendered.contains("12345"));
        assert!(rendered.contains("01020304"));
    }

    #[test]
    fn whoami_renders_empty_scopes() {
        let w = WhoAmI {
            session: "frank".into(),
            scopes: vec![],
            exp: 1,
            jti_hex: "00".repeat(16),
        };
        let rendered = render_whoami(&w);
        assert!(rendered.contains("(none)"));
    }

    #[test]
    fn render_sessions_handles_empty() {
        let out = render_sessions(&[]);
        assert!(out.contains("(no active sessions)"));
    }

    #[test]
    fn render_sessions_shows_row_per_session() {
        let out = render_sessions(&[
            SessionSummary { name: "alice".into(), runtimes: 1, components: 2, instances: 3 },
            SessionSummary { name: "bob".into(), runtimes: 0, components: 0, instances: 0 },
        ]);
        assert!(out.contains("alice"));
        assert!(out.contains("bob"));
        assert!(out.contains("NAME"));
    }

    // Not testing `whoami_from_env` directly — cargo runs tests
    // multi-threaded by default and mutating `TEGMENTUM_TOKEN` from
    // one test would race with anything else that reads it. Env
    // wiring is exercised via the tegmentumctl e2e tests, which use
    // a subprocess.
}
