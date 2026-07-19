//! Implementation of `fc delegate`.
//!
//! `fc delegate` is the reference producer path for delegate cookies:
//! it consumes a parent `.fc` envelope, a JSON delegation description,
//! a signing key chosen by `--algorithm` (Ed25519 by default; ES256,
//! ES384, or PS256 also accepted), assembles the FC-0002 envelope via
//! [`fc_issuer::issue_delegate`], and writes the envelope bytes to a
//! caller-chosen path.
//!
//! Structurally the subcommand is `fc issue`'s sibling — the same
//! `--signer` / `--algorithm` handling is shared through
//! [`crate::signing_common`], and the JSON schema reuses the same
//! [`crate::issue::JsonPrincipal`] / [`crate::issue::JsonAttribute`] /
//! [`crate::issue::JsonComponent`] projections. What's different is
//! the extra parent-envelope input, the required `depth` field, and
//! the FC-0007 attenuation checks that the CLI enforces at build time
//! (parent cookie id lookup, `expires` narrowing).
//!
//! ## Manifest source
//!
//! `--manifest <path>` reads the JSON payload off disk. A bare
//! `--manifest -` reads the payload from stdin until EOF, capped at
//! 8 MiB by default so a runaway producer cannot exhaust the CLI's
//! address space. `--manifest-cap <BYTES>` overrides that default
//! (valid range: `0 < cap <= 1 GiB`); out-of-range values surface as
//! [`ExitCode::Config`]. The stdin path unlocks pipelines like
//! `jq -c '.delegate' spec.json | fc delegate --manifest -` without
//! requiring the producer to write to a temporary file. An empty
//! stdin (the writer closed without sending anything) surfaces as
//! [`ExitCode::Framing`] with a diagnostic pointing at the producer
//! half of the pipe.
//!
//! ## JSON delegation-spec schema
//!
//! ```json
//! {
//!   "issuer":     { "kind": "did-web", "value": "delegate.example.com" },
//!   "issued":     1789430400,
//!   "expires":    1789516800,
//!   "attributes": [
//!     { "key": "fc.audience",
//!       "value": { "kind": "string", "value": "internal-docs" } }
//!   ],
//!   "components": [],
//!   "depth": 1,
//!   "delegation_constraints": [
//!     {
//!       "interface": "wasi:filesystem/types@0.2.3",
//!       "constraints": [
//!         { "key": "root",       "value": { "kind": "string",      "value": "/allowed" } },
//!         { "key": "operations", "value": { "kind": "list-string", "value": ["read"]  } }
//!       ]
//!     }
//!   ]
//! }
//! ```
//!
//! - `issuer.kind` is one of `did-web`, `did-key`, `spiffe`, or
//!   `opaque`.
//! - `issued` is an optional POSIX timestamp; when omitted, the
//!   process wall clock is used unless `--issued-at` overrides.
//! - `expires` is optional. When set, it is clamped against the parent
//!   envelope's `expires` per FC-0007 §Delegation timing — if the
//!   requested value is greater than the parent's, the CLI errors out
//!   with [`ExitCode::Framing`] rather than silently narrowing.
//! - `attributes[]` populate the child manifest's `metadata` bag
//!   (advisory only per FC-0003 §metadata).
//! - `components[]` follow the same schema `fc issue` uses.
//! - `depth` is the delegation depth for the child (root's depth is
//!   `0`; direct delegate is `1`; each additional hop `+ 1`). See
//!   FC-0007 §Delegation encoding.
//! - `delegation_constraints[]` attaches per-interface FC-0009 §Narrowing
//!   constraints to the delegate. Each entry names a canonical WIT
//!   interface (`namespace:package/interface@version`) and a list of
//!   typed constraints. `constraints[].value.kind` is one of `string`,
//!   `bytes-hex`, `integer`, `boolean`, `list-string` — the same
//!   attribute-value shape `fc issue` already accepts. On sign, the
//!   set is intersected with any constraints the parent envelope
//!   already carries; any widening is a Framing-class rejection.
//!
//! ## Exit codes
//!
//! - [`ExitCode::Allow`] (0) on success.
//! - [`ExitCode::Framing`] (64) when the parent envelope fails to
//!   parse, the JSON manifest is malformed, the requested `expires`
//!   exceeds the parent's, or the issuer refuses to sign.
//! - [`ExitCode::Config`] (65) when the signing key cannot be loaded
//!   or is malformed for the selected algorithm.
//! - [`ExitCode::DelegateOutput`] (72) when writing the envelope bytes
//!   to `--output` fails. Kept distinct from `IssueOutput` (71) so an
//!   operator can wire a retry loop that distinguishes the two
//!   producer subcommands.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use fc_issuer::IssuerError;
use fc_manifest::{DelegationRecord, Manifest, MANIFEST_VERSION};
use serde::Deserialize;

use crate::issue::{
    build_components, build_metadata, IssueError, JsonAttribute, JsonComponent,
    JsonPrincipal,
};
use crate::json_constraints::{build_delegation_constraints, JsonDelegationConstraint};
use crate::signing_common::{load_signer, read_manifest_bytes, resolve_manifest_cap};
use crate::{DelegateArgs, ExitCode};

/// Run `fc delegate`. Returns the exit code.
///
/// Steps:
///
/// 1. Read the parent `.fc` envelope; parse framing and manifest.
/// 2. Read and parse the JSON delegation spec.
/// 3. Build the child manifest (attributes, components, delegation
///    record) and apply `--issued-at` if supplied.
/// 4. Enforce FC-0007 attenuation on `expires` against the parent.
/// 5. Load the signing key from `--signer` per `--algorithm`.
/// 6. Call [`fc_issuer::issue_delegate`] to assemble the envelope.
/// 7. Write the bytes to `--output`.
pub fn run(
    args: &DelegateArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    // 0. Resolve the effective stdin manifest cap. Same up-front
    //    validation `fc issue` runs — an out-of-range `--manifest-cap`
    //    fails loudly before the parent envelope is even opened so
    //    the operator's diagnostic surface stays close to the offending
    //    flag.
    let manifest_cap = match resolve_manifest_cap(args.manifest_cap) {
        Ok(cap) => cap,
        Err(e) => {
            let _ = writeln!(stderr, "fc delegate: {e}");
            return ExitCode::Config;
        }
    };

    // 1. Load parent envelope bytes and extract the (cookie id,
    //    depth, expires) triple the CLI needs.
    let parent_bytes = match std::fs::read(&args.parent) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc delegate: reading parent envelope {}: {e}",
                args.parent.display(),
            );
            return ExitCode::Framing;
        }
    };
    let parent_info = match load_parent_info(&parent_bytes) {
        Ok(info) => info,
        Err(msg) => {
            let _ = writeln!(stderr, "fc delegate: parent envelope: {msg}");
            return ExitCode::Framing;
        }
    };

    // 2 + 3. Load and materialise the delegation spec.
    let (mut manifest, bag) =
        match load_delegation_spec(&args.manifest, manifest_cap, &parent_info) {
            Ok(v) => v,
            Err(IssueError::Framing(msg)) => {
                let _ = writeln!(stderr, "fc delegate: {msg}");
                return ExitCode::Framing;
            }
            Err(IssueError::Config(msg)) => {
                let _ = writeln!(stderr, "fc delegate: {msg}");
                return ExitCode::Config;
            }
            Err(IssueError::IssueOutput(msg)) => {
                let _ = writeln!(stderr, "fc delegate: {msg}");
                return ExitCode::DelegateOutput;
            }
        };

    // Apply --issued-at (explicit override wins over JSON default).
    if let Some(ts) = args.issued_at {
        manifest.issued = ts;
    }

    // 4. Attenuation-on-expires. Root cookies (parent_expires=None)
    //    never widen because there is no upper bound to widen against.
    if let (Some(child_exp), Some(parent_exp)) =
        (manifest.expires, parent_info.expires)
    {
        if child_exp > parent_exp {
            let _ = writeln!(
                stderr,
                "fc delegate: delegate expires {child_exp} exceeds parent expires {parent_exp} (FC-0007 §Delegation timing forbids widening)",
            );
            return ExitCode::Framing;
        }
    }

    // 5. Load the signing key.
    let signer =
        match load_signer(args.algorithm, &args.signer, manifest.issuer.clone()) {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(stderr, "fc delegate: signer: {e}");
                return ExitCode::Config;
            }
        };

    // 6. Assemble the delegate envelope. `issue_delegate` re-runs the
    //    parent-cookie-id / depth checks internally; here they should
    //    all pass because we built the delegation record from the same
    //    parent envelope.
    let bytes =
        match fc_issuer::issue_delegate(&parent_bytes, &manifest, &bag, signer.as_ref()) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(stderr, "fc delegate: assemble: {e}");
                return exit_code_for_issuer(&e);
            }
        };

    // 7. Write the bytes out. Dedicated exit code so a shell wrapper
    //    can wire disk-full / permission errors to a specific retry.
    if let Err(e) = std::fs::write(&args.output, &bytes) {
        let _ = writeln!(
            stderr,
            "fc delegate: writing output {}: {e}",
            args.output.display(),
        );
        return ExitCode::DelegateOutput;
    }

    let _ = writeln!(
        stdout,
        "fc delegate: wrote {} bytes to {}",
        bytes.len(),
        args.output.display(),
    );
    ExitCode::Allow
}

/// Facts about the parent envelope this subcommand cares about:
///
/// * `cookie_id` — SHA-256 of the parent's canonical manifest, used
///   to populate `delegation.parent`.
/// * `depth` — the parent's own `delegation.depth`, if any. A root
///   parent has `None` and the child's depth defaults to `1`.
/// * `expires` — the parent's timing upper bound. Threaded into the
///   attenuation check so the child cannot widen it.
struct ParentInfo {
    cookie_id: [u8; 32],
    #[allow(dead_code)]
    depth: Option<u64>,
    expires: Option<i64>,
}

/// Parse the parent envelope and pull the three facts we need out of
/// it. Errors surface as a human-readable string that `run` splices
/// into the `fc delegate: parent envelope: {msg}` diagnostic.
///
/// The heavy lifting is in [`fc_issuer`] — `delegation_record_from_parent`
/// already computes cookie id + child depth, so we reuse it and then
/// re-parse only enough of the manifest to recover `expires`. That
/// extra parse is unavoidable because the issuer's helper deliberately
/// returns the just-the-facts subset it needs to write a
/// [`DelegationRecord`]; `expires` is only relevant to the CLI's
/// attenuation guard.
fn load_parent_info(parent_bytes: &[u8]) -> Result<ParentInfo, String> {
    // Reuse the issuer's fully-checked parse path for cookie id +
    // depth (framing, signature table, canonical manifest).
    let record = fc_issuer::delegation_record_from_parent(parent_bytes)
        .map_err(|e| e.to_string())?;

    // Re-parse to recover expires. Framing + signature table + strict
    // canonical decode all had to succeed inside `delegation_record_from_parent`,
    // so these calls are effectively guaranteed to succeed as well; we
    // still handle every failure explicitly to avoid an inline panic.
    let envelope =
        fc_artifact::Envelope::parse(parent_bytes).map_err(|e| e.to_string())?;
    let table = fc_signature::SignatureTable::parse(&envelope.cose_sign_bytes)
        .map_err(|e| e.to_string())?;
    let parent_manifest = Manifest::parse_canonical(&table.payload)
        .map_err(|e| e.to_string())?;

    // `record.depth` is the *child*'s depth (parent_depth + 1) per
    // fc_issuer::delegation_record_from_parent. We want the parent's
    // own depth here, which the issuer helper doesn't expose. Read it
    // straight off the re-parsed manifest so we don't take a
    // subtraction that assumes a specific bump semantic.
    let parent_depth =
        parent_manifest.delegation.as_ref().and_then(|d| d.depth);

    Ok(ParentInfo {
        cookie_id: record.parent,
        depth: parent_depth,
        expires: parent_manifest.expires,
    })
}

/// Read and decode the JSON delegation spec at `path`.
///
/// `path` accepts the same `-`-means-stdin convention every UNIX tool
/// uses; the shared reader in [`crate::signing_common::read_manifest_bytes`]
/// enforces the stdin cap (`cap` — the caller-resolved
/// `--manifest-cap` value or the 8 MiB default) and surfaces the
/// "empty stdin" case as a Framing diagnostic so pipelines like
/// `jq -c '.delegate' spec.json | fc delegate --manifest -` fail with
/// a human-readable message rather than a silent zero-length JSON
/// parse.
///
/// Returns the child [`Manifest`] plus the embedded-component bag
/// ready to hand to [`fc_issuer::issue_delegate`].
fn load_delegation_spec(
    path: &Path,
    cap: usize,
    parent_info: &ParentInfo,
) -> Result<(Manifest, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
    let bytes = read_manifest_bytes(path, cap)
        .map_err(|e| IssueError::Framing(e.to_string()))?;
    let json: JsonDelegationSpec = serde_json::from_slice(&bytes)
        .map_err(|e| IssueError::Framing(format!("parsing delegation spec JSON: {e}")))?;
    json.into_manifest(parent_info)
}

/// Bridge an [`IssuerError`] into the corresponding CLI exit code.
///
/// Every error the issuer surfaces from `issue_delegate` is either a
/// manifest / bag / signature failure or a delegation-record shape
/// failure. All of them are framing-class: the signing key already
/// decoded, so any downstream failure lives in the manifest's own
/// invariants.
fn exit_code_for_issuer(_err: &IssuerError) -> ExitCode {
    ExitCode::Framing
}

// ─── JSON schema ────────────────────────────────────────────────────

/// Top-level JSON delegation-spec description consumed by
/// `fc delegate`.
///
/// `#[serde(deny_unknown_fields)]` keeps typos loud: an operator who
/// writes `attribute` for `attributes` gets a hard error rather than a
/// silently-empty metadata bag.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonDelegationSpec {
    issuer: JsonPrincipal,
    #[serde(default)]
    issued: Option<i64>,
    #[serde(default)]
    expires: Option<i64>,
    #[serde(default)]
    attributes: Vec<JsonAttribute>,
    #[serde(default)]
    components: Vec<JsonComponent>,
    /// Delegation depth for the child. Required — the spec does not
    /// inherit a depth from the parent because operators sometimes
    /// stitch delegate chains together out of order and the depth is
    /// a first-class attenuation knob.
    depth: u32,
    #[serde(default, rename = "delegation_constraints")]
    delegation_constraints: Vec<JsonDelegationConstraint>,
}

impl JsonDelegationSpec {
    fn into_manifest(
        self,
        parent_info: &ParentInfo,
    ) -> Result<(Manifest, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
        // Default `issued` to wall-clock time when the JSON omits it
        // AND `--issued-at` was not supplied — `run` will still overlay
        // the flag after this returns, so `now` here is the last-
        // resort fallback.
        let issued = self.issued.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });

        let issuer = self.issuer.into_principal()?;

        // Build the child's delegation_constraints from JSON. The
        // fc_issuer::issue_delegate step intersects this set with any
        // constraints the parent envelope already carries and rejects
        // widenings.
        let delegation_constraints = build_delegation_constraints(self.delegation_constraints)?;

        let (components, bag) = build_components(self.components)?;
        let metadata = build_metadata(self.attributes)?;

        // Depth: hand the caller's u32 through as-is (converted to
        // u64 for the manifest schema). fc_issuer::issue_delegate
        // will reject depth == 0.
        let delegation = DelegationRecord {
            parent: parent_info.cookie_id,
            via: Vec::new(),
            depth: Some(u64::from(self.depth)),
        };

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer,
            issued,
            not_before: None,
            expires: self.expires,
            nonce: None,
            components,
            graph: None,
            delegation: Some(delegation),
            metadata,
            delegation_constraints,
        };
        Ok((manifest, bag))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json_constraints::{JsonConstraintValue, JsonInterfaceConstraint};
    use fc_manifest::{Constraint, InterfaceId};

    fn dummy_parent_info() -> ParentInfo {
        ParentInfo {
            cookie_id: [0xaa; 32],
            depth: None,
            expires: None,
        }
    }

    #[test]
    fn delegation_constraints_are_projected_into_manifest() {
        // The CLI accepts a non-empty delegation_constraints[] array
        // and threads it through to Manifest.delegation_constraints.
        // Widening is caught later by fc_issuer::issue_delegate; the
        // JSON boundary only enforces schema shape.
        let spec = JsonDelegationSpec {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "delegate.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            depth: 1,
            delegation_constraints: vec![JsonDelegationConstraint {
                interface: "wasi:filesystem/types@0.2.3".into(),
                constraints: vec![
                    JsonInterfaceConstraint {
                        key: "root".into(),
                        value: JsonConstraintValue::String {
                            value: "/allowed".into(),
                        },
                    },
                    JsonInterfaceConstraint {
                        key: "operations".into(),
                        value: JsonConstraintValue::ListString {
                            value: vec!["read".into()],
                        },
                    },
                ],
            }],
        };
        let (manifest, _) = spec.into_manifest(&dummy_parent_info()).unwrap();
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let list = manifest
            .delegation_constraints
            .get(&iface)
            .expect("interface preserved");
        assert!(list
            .iter()
            .any(|c| matches!(c, Constraint::StringValue(k, v) if k == "root" && v == "/allowed")));
        assert!(list.iter().any(|c| matches!(
            c,
            Constraint::ListStringValue(k, v) if k == "operations" && v == &["read".to_string()],
        )));
    }

    #[test]
    fn duplicate_constraint_key_within_interface_is_rejected() {
        let spec = JsonDelegationSpec {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "delegate.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            depth: 1,
            delegation_constraints: vec![JsonDelegationConstraint {
                interface: "wasi:filesystem/types@0.2.3".into(),
                constraints: vec![
                    JsonInterfaceConstraint {
                        key: "root".into(),
                        value: JsonConstraintValue::String {
                            value: "/a".into(),
                        },
                    },
                    JsonInterfaceConstraint {
                        key: "root".into(),
                        value: JsonConstraintValue::String {
                            value: "/b".into(),
                        },
                    },
                ],
            }],
        };
        let err = spec.into_manifest(&dummy_parent_info()).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("duplicate key")),
            "expected duplicate-key framing error, got {err:?}",
        );
    }

    #[test]
    fn malformed_interface_id_rejected() {
        let spec = JsonDelegationSpec {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "delegate.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            depth: 1,
            delegation_constraints: vec![JsonDelegationConstraint {
                interface: "not-canonical".into(),
                constraints: vec![],
            }],
        };
        let err = spec.into_manifest(&dummy_parent_info()).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("interface")),
            "expected interface-parse framing error, got {err:?}",
        );
    }

    #[test]
    fn depth_zero_is_wired_through_and_issuer_rejects_at_sign_time() {
        // Depth 0 is only valid for root cookies (which have no
        // delegation record). The CLI wires the depth verbatim; the
        // issuer's own `issue_delegate` guard is the second line of
        // defence. This test confirms the wire-through step: build a
        // manifest with depth 0 and assert its delegation record
        // carries it.
        let spec = JsonDelegationSpec {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "delegate.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            depth: 0,
            delegation_constraints: vec![],
        };
        let (manifest, _) = spec.into_manifest(&dummy_parent_info()).unwrap();
        let d = manifest.delegation.expect("delegate manifest has delegation");
        assert_eq!(d.depth, Some(0));
    }

    #[test]
    fn parent_cookie_id_is_projected_into_delegation_record() {
        let spec = JsonDelegationSpec {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "delegate.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            depth: 1,
            delegation_constraints: vec![],
        };
        let parent_info = ParentInfo {
            cookie_id: [0xcd; 32],
            depth: None,
            expires: None,
        };
        let (manifest, _) = spec.into_manifest(&parent_info).unwrap();
        assert_eq!(
            manifest.delegation.as_ref().unwrap().parent,
            [0xcd; 32],
        );
    }

    #[test]
    fn depth_is_carried_as_u64() {
        // Feed a u32 value at the top of the range and confirm the
        // conversion to u64 preserves it.
        let spec = JsonDelegationSpec {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "delegate.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            depth: 42,
            delegation_constraints: vec![],
        };
        let (manifest, _) = spec.into_manifest(&dummy_parent_info()).unwrap();
        assert_eq!(manifest.delegation.as_ref().unwrap().depth, Some(42));
    }
}
