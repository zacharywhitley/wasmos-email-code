//! FC-0029 §17 / §22 CLI subcommands.
//!
//! `fc request list [--waiting] --store <path>` enumerates the
//! requests in a locally-persisted [`MemoryAuthorizationStore`].
//! `--waiting` filters to requests currently in the Waiting state
//! (the common operator query: "what is stuck?").
//!
//! `fc respond --store <path> --request-id <id> --requirement <id>
//!  --value <bool|string>` submits a satisfied value for a
//! requirement — the store records it, marks the requirement
//! satisfied, and appends a `RequirementSatisfied` event to the
//! journal.
//!
//! Both subcommands talk to the store DIRECTLY (not via a running
//! `fc-cli-daemon`). The daemon consumes fc-authz-manager over an
//! FC-0030 §7.1 CLI transport; this subcommand is for operators +
//! tests who need to inspect or drive a Continuity or Memory store
//! snapshot without spinning up the full service. The two entry
//! points are complementary, not redundant.
//!
//! # Store path convention
//!
//! `--store <path>` names a file containing the wire form the
//! [`MemoryAuthorizationStore::to_bytes`] path produces. The file
//! is read at command start and, for `respond`, rewritten at
//! command end. Concurrent operators driving the same file get
//! last-write-wins semantics; a real deployment threading multiple
//! writers uses a Continuity-backed store instead.

use std::io::Write;
use std::path::PathBuf;

use clap::Parser;
use fc_authz_request::{
    AuthorizationOutcome, Provenance, RequestId, RequestState, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore, StoreError};

use crate::ExitCode;

/// Arguments for `fc request list`.
#[derive(Debug, Parser)]
pub struct RequestListArgs {
    /// Path to the durable store file. Read at command start;
    /// contents must be an [`MemoryAuthorizationStore::to_bytes`]
    /// output.
    #[arg(long = "store", value_name = "PATH")]
    pub store: PathBuf,
    /// Only show requests currently in the Waiting state.
    #[arg(long)]
    pub waiting: bool,
    /// Emit one JSON object per line (line-delimited JSON) instead
    /// of the human-readable table default.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `fc respond`.
#[derive(Debug, Parser)]
pub struct RespondArgs {
    /// Path to the durable store file. Read at command start,
    /// rewritten at command end.
    #[arg(long = "store", value_name = "PATH")]
    pub store: PathBuf,
    /// Durable id of the request whose requirement is being
    /// answered.
    #[arg(long = "request-id", value_name = "ID")]
    pub request_id: String,
    /// Store-unique id of the requirement inside the request.
    #[arg(long = "requirement", value_name = "ID")]
    pub requirement: String,
    /// Response value — a `bool` (`true` / `false`) or a `string:`-
    /// prefixed literal. Additional shapes follow the same
    /// convention (`integer:42`, `bytes:hex...`).
    #[arg(long = "value", value_name = "VALUE")]
    pub value: String,
    /// Free-form kind for the [`Provenance`] record — matches the
    /// resolver-kind field FC-0029 §35 requires. Defaults to
    /// `"cli"` so operator responses are distinguishable from
    /// automated resolvers in the audit trail.
    #[arg(long = "resolver-kind", value_name = "KIND", default_value = "cli")]
    pub resolver_kind: String,
    /// Optional idempotent-response id — §26 dedupes redeliveries
    /// with the same `(request_id, response_id)`.
    #[arg(long = "response-id", value_name = "ID")]
    pub response_id: Option<String>,
    /// POSIX epoch seconds stamped on the provenance record.
    /// Defaults to 0 for tests; operators overriding this get
    /// deterministic audit-trail timestamps.
    #[arg(long, default_value_t = 0)]
    pub now: i64,
}

/// Implementation of `fc request list`.
pub fn run_list(
    args: &RequestListArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let store = match load_store(&args.store) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc request list: {e}");
            return ExitCode::Framing;
        }
    };
    let ids = store.ids();
    if !args.json {
        let _ = writeln!(stdout, "{:<40} {:<10} {:<8}", "REQUEST-ID", "STATE", "REQS");
    }
    for id in ids {
        let snap = match store.get(&id) {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(stderr, "fc request list: get {id}: {e}");
                continue;
            }
        };
        if args.waiting && snap.state != RequestState::Waiting {
            continue;
        }
        if args.json {
            let _ = writeln!(
                stdout,
                "{{\"request_id\":\"{}\",\"state\":\"{}\",\"requirements\":{}}}",
                snap.id,
                format!("{:?}", snap.state).to_lowercase(),
                snap.requirements.len()
            );
        } else {
            let _ = writeln!(
                stdout,
                "{:<40} {:<10?} {:<8}",
                snap.id.as_str(),
                snap.state,
                snap.requirements.len()
            );
        }
    }
    ExitCode::Allow
}

/// Implementation of `fc respond`.
pub fn run_respond(
    args: &RespondArgs,
    _stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let store = match load_store(&args.store) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc respond: {e}");
            return ExitCode::Framing;
        }
    };

    let value = match parse_value(&args.value) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(stderr, "fc respond: --value {}: {e}", args.value);
            return ExitCode::Config;
        }
    };

    let request_id = RequestId::new(args.request_id.clone());
    let requirement_id = RequirementId::new(args.requirement.clone());
    let provenance = Provenance {
        resolver_kind: args.resolver_kind.clone(),
        authenticated_principal: None,
        at: args.now,
        response_id: args.response_id.clone(),
    };
    if let Err(e) = store.submit_value(
        &request_id,
        &requirement_id,
        value,
        provenance,
        args.now,
    ) {
        let _ = writeln!(stderr, "fc respond: submit_value: {e}");
        return match e {
            StoreError::Request(_) => ExitCode::Framing,
            _ => ExitCode::Framing,
        };
    }

    // If every requirement is now satisfied, transition to Allowed
    // — mirrors the manager-side reevaluation that would run on
    // submit_fact. Operators explicitly holding a request Waiting
    // longer (e.g. for a follow-up requirement) invoke
    // `fc request list --waiting` to check state and can add
    // requirements via a separate command in a follow-on arc.
    let snap = store.get(&request_id).unwrap();
    if snap.requirements.iter().all(|r| r.satisfied.is_some())
        && snap.state == RequestState::Waiting
    {
        // The Allowed outcome carries a CapabilityReference — the
        // MVP shape uses the request's operation_hash + zeroed
        // policy metadata; a real deployment overrides via the
        // manager. This mirrors AuthorizationRequestManager's
        // pre-Phase-3-fallback shape (§67).
        let cap_ref = fc_authz_request::CapabilityReference {
            id: format!("cli:respond:{}", snap.id),
            operation_hash: snap.operation_hash.clone(),
            policy_version: 0,
            scope: fc_authz_request::Scope::OneShot,
            use_count: fc_authz_request::UseCount::OneShot,
            expires_at: None,
        };
        if let Err(e) = store.set_state(
            &request_id,
            RequestState::Allowed,
            Some(AuthorizationOutcome::Allowed(cap_ref)),
            args.now,
        ) {
            let _ = writeln!(stderr, "fc respond: terminalise: {e}");
            return ExitCode::Framing;
        }
    }

    // Rewrite the store file with the mutated snapshot.
    let bytes = store.to_bytes();
    if let Err(e) = std::fs::write(&args.store, &bytes) {
        let _ = writeln!(
            stderr,
            "fc respond: writing store back to {}: {e}",
            args.store.display()
        );
        return ExitCode::Framing;
    }
    ExitCode::Allow
}

fn load_store(path: &std::path::Path) -> Result<MemoryAuthorizationStore, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("reading {}: {e}", path.display()))?;
    MemoryAuthorizationStore::from_bytes(&bytes)
        .map_err(|e| format!("parsing {}: {e}", path.display()))
}

/// Decode a CLI-supplied `--value`. Accepts:
///
/// - `true` / `false` → `SatisfiedValue::Boolean`
/// - `string:LITERAL` → `SatisfiedValue::String`
/// - `integer:N` → `SatisfiedValue::Integer`
/// - `bytes:HEX` → `SatisfiedValue::Bytes` (hex-decoded)
///
/// Bare literals without a prefix (other than the two boolean
/// keywords) are ambiguous and rejected — operators MUST prefix
/// their type explicitly.
fn parse_value(raw: &str) -> Result<SatisfiedValue, String> {
    match raw {
        "true" => Ok(SatisfiedValue::Boolean(true)),
        "false" => Ok(SatisfiedValue::Boolean(false)),
        _ => {
            if let Some(s) = raw.strip_prefix("string:") {
                Ok(SatisfiedValue::String(s.to_owned()))
            } else if let Some(s) = raw.strip_prefix("integer:") {
                s.parse::<i64>()
                    .map(SatisfiedValue::Integer)
                    .map_err(|e| format!("parsing integer: {e}"))
            } else if let Some(s) = raw.strip_prefix("bytes:") {
                let bytes = hex_decode(s)?;
                Ok(SatisfiedValue::Bytes(bytes))
            } else {
                Err(
                    "unrecognised value shape; use `true` / `false`, or prefix with \
                     `string:` / `integer:` / `bytes:`"
                        .to_string(),
                )
            }
        }
    }
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("hex string must be even length".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for chunk in s.as_bytes().chunks(2) {
        let hi = decode_nibble(chunk[0])?;
        let lo = decode_nibble(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn decode_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex byte: {:?}", b as char)),
    }
}
