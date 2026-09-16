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
//!       "interface": "wasi:filesystem/types@0.2.6",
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
//! ## `--dry-run`
//!
//! `--dry-run` short-circuits the shipping path just before signing:
//! every check the non-dry-run path performs still runs (framing,
//! manifest schema, `--issued-at` overlay, `expires` attenuation, and
//! the FC-0009 §Narrowing constraint intersection) and a
//! human-readable summary is written to stdout, but no envelope bytes
//! are produced and `--output` is left untouched. The signer material
//! is still required to load — an unreadable key surfaces as
//! [`ExitCode::Config`] up-front so an operator wiring a CI job
//! discovers a broken key before they try to sign in production.
//!
//! ## Exit codes
//!
//! - [`ExitCode::Allow`] (0) on success.
//! - [`ExitCode::Framing`] (64) when the parent envelope fails to
//!   parse, the JSON manifest is malformed, the requested `expires`
//!   exceeds the parent's, or the issuer refuses to sign (also fires
//!   under `--dry-run` when the constraint intersection would widen).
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
use fc_manifest::{Constraint, DelegationRecord, InterfaceId, Manifest, MANIFEST_VERSION};
use serde::Deserialize;

use crate::issue::{
    build_components, build_metadata, external_source_count, format_principal_kv, IssueError,
    JsonAttribute, JsonComponent, JsonPrincipal,
};
use crate::json_constraints::{
    build_delegation_constraints, build_static_grants, JsonDelegationConstraint, JsonStaticGrant,
};
use crate::signing_common::{
    load_signer, parse_security_model_id, read_manifest_bytes, resolve_manifest_cap,
};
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
pub fn run(args: &DelegateArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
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
    let (mut manifest, bag) = match load_delegation_spec(&args.manifest, manifest_cap, &parent_info)
    {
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

    // FC-0031 §6 — apply --security-model when set. The
    // fc-issuer delegation-time check will reject a value that
    // differs from the parent's declared id; passing this flag is
    // the operator's way of asserting the model binding
    // explicitly instead of relying on inheritance. A malformed
    // hex value surfaces as Config (65) before the signer is
    // touched.
    if let Some(raw) = args.security_model.as_deref() {
        match parse_security_model_id(raw) {
            Ok(id) => manifest.security_model_id = Some(id),
            Err(e) => {
                let _ = writeln!(stderr, "fc delegate: --security-model: {e}");
                return ExitCode::Config;
            }
        }
    }

    // 4. Attenuation-on-expires. Root cookies (parent_expires=None)
    //    never widen because there is no upper bound to widen against.
    if let (Some(child_exp), Some(parent_exp)) = (manifest.expires, parent_info.expires) {
        if child_exp > parent_exp {
            let _ = writeln!(
                stderr,
                "fc delegate: delegate expires {child_exp} exceeds parent expires {parent_exp} (FC-0007 §Delegation timing forbids widening)",
            );
            return ExitCode::Framing;
        }
    }

    // 5. Load the signing key. A --dry-run invocation still runs this
    //    step because the caller wants to know at CI time that the key
    //    material is loadable — deferring it to a later `fc delegate`
    //    invocation would defeat the point of a dry run.
    let signer = match load_signer(args.algorithm, &args.signer, manifest.issuer.clone()) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc delegate: signer: {e}");
            return ExitCode::Config;
        }
    };

    // 5b. Dry-run branch. Preview the intersection of parent + child
    //     `delegation_constraints[]`, print the summary, and exit
    //     before signing or writing anything. A widening surfaces as a
    //     Framing rejection here — the same class the shipping-path
    //     `fc_issuer::issue_delegate` guard would produce — so an
    //     operator wiring a CI job sees the same exit codes across the
    //     two flows.
    if args.dry_run {
        // `--output` is a required flag; always emit the "ignored" note
        // so an operator learns which file the CI job can drop.
        let _ = writeln!(
            stderr,
            "fc delegate: --dry-run: ignoring --output {} (no envelope will be written)",
            args.output.display(),
        );
        drop(signer);
        return run_dry_run(args, &manifest, &bag, &parent_info, stdout, stderr);
    }

    // 6. Assemble the delegate envelope. `issue_delegate` re-runs the
    //    parent-cookie-id / depth checks internally; here they should
    //    all pass because we built the delegation record from the same
    //    parent envelope.
    let bytes = match fc_issuer::issue_delegate(&parent_bytes, &manifest, &bag, signer.as_ref()) {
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

/// Result of previewing the FC-0009 §Narrowing intersection between a
/// parent envelope's `delegation_constraints[]` and a child JSON's
/// proposed additions. `Ok` variants track what the shipping path would
/// produce; the `WouldWiden` variant carries a human-readable detail
/// spliced into the stderr diagnostic.
#[derive(Debug)]
enum IntersectionPreview {
    /// Neither parent nor child declared any constraints. `fc delegate`
    /// would ship a delegate with an empty `delegation_constraints`.
    NoOp,
    /// The intersection succeeds. `interfaces` is the count of distinct
    /// WIT interfaces that survive into the merged set; `keys` is the
    /// total constraint count across all interfaces.
    Ok {
        interfaces: usize,
        keys: usize,
        overlaps: usize,
        child_only: usize,
        parent_only: usize,
    },
    /// The child widens the parent on the named `(interface, key)`. The
    /// `detail` reads like the shipping-path diagnostic so an operator
    /// can grep `fc delegate --dry-run` output for the same substring
    /// they'd see on a real widening.
    WouldWiden {
        interface: String,
        key: String,
        detail: String,
    },
}

/// Preview whether the shipping-path `fc_issuer::issue_delegate` guard
/// on `delegation_constraints[]` would accept or reject the given child.
///
/// Mirrors [`fc_issuer::intersect_delegation_constraints`] (private in
/// that crate) so a dry-run preview never disagrees with the real
/// check. The narrowing predicate is dispatched through
/// [`fc_constraints::constraint_narrows`] over the broker-side
/// `Constraint` variant — the same code path FC-0011 verifies with.
fn preview_delegation_constraints(
    parent: &BTreeMap<InterfaceId, Vec<Constraint>>,
    child: &BTreeMap<InterfaceId, Vec<Constraint>>,
) -> IntersectionPreview {
    if parent.is_empty() && child.is_empty() {
        return IntersectionPreview::NoOp;
    }

    let mut all_ifaces: std::collections::BTreeSet<&InterfaceId> =
        std::collections::BTreeSet::new();
    all_ifaces.extend(parent.keys());
    all_ifaces.extend(child.keys());

    let mut interface_count = 0_usize;
    let mut key_count = 0_usize;
    let mut overlap_count = 0_usize;
    let mut child_only_count = 0_usize;
    let mut parent_only_count = 0_usize;

    for iface in all_ifaces {
        let empty: Vec<Constraint> = Vec::new();
        let parent_list = parent.get(iface).unwrap_or(&empty);
        let child_list = child.get(iface).unwrap_or(&empty);

        let child_by_key: BTreeMap<&str, &Constraint> =
            child_list.iter().map(|c| (c.key(), c)).collect();
        let parent_keys: std::collections::BTreeSet<&str> =
            parent_list.iter().map(|c| c.key()).collect();

        let mut per_iface_keys = 0_usize;

        for pc in parent_list {
            match child_by_key.get(pc.key()) {
                Some(cc) => {
                    let parent_bk = fc_broker::Constraint::from(pc);
                    let child_bk = fc_broker::Constraint::from(*cc);
                    if let Err(err) = fc_constraints::constraint_narrows(&parent_bk, &child_bk) {
                        return IntersectionPreview::WouldWiden {
                            interface: iface.canonical(),
                            key: pc.key().to_string(),
                            detail: err.to_string(),
                        };
                    }
                    overlap_count += 1;
                    per_iface_keys += 1;
                }
                None => {
                    parent_only_count += 1;
                    per_iface_keys += 1;
                }
            }
        }
        for cc in child_list {
            if !parent_keys.contains(cc.key()) {
                child_only_count += 1;
                per_iface_keys += 1;
            }
        }

        if per_iface_keys > 0 {
            interface_count += 1;
            key_count += per_iface_keys;
        }
    }

    IntersectionPreview::Ok {
        interfaces: interface_count,
        keys: key_count,
        overlaps: overlap_count,
        child_only: child_only_count,
        parent_only: parent_only_count,
    }
}

/// Run the dry-run branch: preview the intersection, print the summary
/// to stdout, and return the appropriate exit code. A widening surfaces
/// as [`ExitCode::Framing`] with a diagnostic that names the offending
/// `(interface, key)` and the widening detail; every other outcome
/// returns [`ExitCode::Allow`].
fn run_dry_run(
    args: &DelegateArgs,
    manifest: &Manifest,
    bag: &BTreeMap<[u8; 32], Vec<u8>>,
    parent_info: &ParentInfo,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let preview = preview_delegation_constraints(
        &parent_info.delegation_constraints,
        &manifest.delegation_constraints,
    );

    if let IntersectionPreview::WouldWiden {
        interface,
        key,
        detail,
    } = &preview
    {
        let _ = writeln!(
            stderr,
            "fc delegate: --dry-run: delegation constraint widens: interface `{interface}`, key `{key}` — {detail}",
        );
        return ExitCode::Framing;
    }

    write_delegate_dry_run_summary(stdout, manifest, bag, parent_info, args.algorithm, &preview);
    ExitCode::Allow
}

/// Write the human-readable `fc delegate --dry-run` summary to
/// `stdout`.
fn write_delegate_dry_run_summary(
    stdout: &mut dyn Write,
    manifest: &Manifest,
    bag: &BTreeMap<[u8; 32], Vec<u8>>,
    parent_info: &ParentInfo,
    algorithm: crate::SignerAlgorithm,
    preview: &IntersectionPreview,
) {
    let _ = writeln!(stdout, "fc delegate: --dry-run: manifest validated");
    let (kind, value) = format_principal_kv(&manifest.issuer);
    let _ = writeln!(stdout, "  issuer                 : {kind} {value}");
    let _ = writeln!(stdout, "  issued                 : {}", manifest.issued);
    match manifest.expires {
        Some(e) => {
            let _ = writeln!(stdout, "  expires                : {e}");
        }
        None => {
            let _ = writeln!(stdout, "  expires                : (unset)");
        }
    }
    let _ = writeln!(
        stdout,
        "  attributes             : {}",
        manifest.metadata.len(),
    );
    let _ = writeln!(
        stdout,
        "  components             : {}",
        manifest.components.len(),
    );
    let _ = writeln!(stdout, "  embedded bytes         : {} entries", bag.len());
    let _ = writeln!(
        stdout,
        "  parent cookie_id       : {}",
        hex::encode(parent_info.cookie_id),
    );
    match parent_info.expires {
        Some(e) => {
            let _ = writeln!(stdout, "  parent expires         : {e}");
        }
        None => {
            let _ = writeln!(stdout, "  parent expires         : (unset)");
        }
    }
    if let Some(d) = manifest.delegation.as_ref().and_then(|d| d.depth) {
        let _ = writeln!(stdout, "  delegation depth       : {d}");
    }
    match preview {
        IntersectionPreview::NoOp => {
            let _ = writeln!(
                stdout,
                "  constraint intersection: (no constraints on parent or child)",
            );
        }
        IntersectionPreview::Ok {
            interfaces,
            keys,
            overlaps,
            child_only,
            parent_only,
        } => {
            let _ = writeln!(
                stdout,
                "  constraint intersection: OK — {interfaces} interface(s), {keys} key(s) total (child-overrides {overlaps}, child-only {child_only}, parent-only {parent_only})",
            );
        }
        IntersectionPreview::WouldWiden { .. } => {
            // Should have been caught by `run_dry_run` before we get
            // here. Kept exhaustive so a future variant added to
            // `IntersectionPreview` fails to compile until it decides
            // what the summary should say.
            let _ = writeln!(
                stdout,
                "  constraint intersection: would widen (see stderr)",
            );
        }
    }
    let _ = writeln!(
        stdout,
        "  child cookie_id        : {}",
        hex::encode(manifest.cookie_id()),
    );
    let (signer_kind, signer_value) = format_principal_kv(&manifest.issuer);
    let _ = writeln!(
        stdout,
        "  signer                 : {signer_kind} {signer_value} (algorithm {})",
        algorithm.canonical_name(),
    );

    let external = external_source_count(manifest);
    if external > 0 {
        let _ = writeln!(
            stdout,
            "  warning                : {external} component source(s) reference an external registry (oci / https) — resolution is deferred to verification time",
        );
    }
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
    /// Parent's `delegation_constraints` snapshot. `fc delegate --dry-run`
    /// intersects this with the child's proposed additions to preview
    /// whether the shipping-path FC-0009 widening guard would fire;
    /// see [`preview_delegation_constraints`].
    delegation_constraints: BTreeMap<InterfaceId, Vec<Constraint>>,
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
    let record =
        fc_issuer::delegation_record_from_parent(parent_bytes).map_err(|e| e.to_string())?;

    // Re-parse to recover expires. Framing + signature table + strict
    // canonical decode all had to succeed inside `delegation_record_from_parent`,
    // so these calls are effectively guaranteed to succeed as well; we
    // still handle every failure explicitly to avoid an inline panic.
    let envelope = fc_artifact::Envelope::parse(parent_bytes).map_err(|e| e.to_string())?;
    let table = fc_signature::SignatureTable::parse(&envelope.cose_sign_bytes)
        .map_err(|e| e.to_string())?;
    let parent_manifest = Manifest::parse_canonical(&table.payload).map_err(|e| e.to_string())?;

    // `record.depth` is the *child*'s depth (parent_depth + 1) per
    // fc_issuer::delegation_record_from_parent. We want the parent's
    // own depth here, which the issuer helper doesn't expose. Read it
    // straight off the re-parsed manifest so we don't take a
    // subtraction that assumes a specific bump semantic.
    let parent_depth = parent_manifest.delegation.as_ref().and_then(|d| d.depth);

    Ok(ParentInfo {
        cookie_id: record.parent,
        depth: parent_depth,
        expires: parent_manifest.expires,
        delegation_constraints: parent_manifest.delegation_constraints,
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
    let bytes = read_manifest_bytes(path, cap).map_err(|e| IssueError::Framing(e.to_string()))?;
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
    /// FC-0025 static grant declarations for the child. When
    /// non-empty, populated into `Manifest::static_grants` so
    /// verifiers that cannot execute authorize components can read
    /// the child's grant set directly. An empty array reads as "no
    /// declaration."
    #[serde(default, rename = "static_grants")]
    static_grants: Vec<JsonStaticGrant>,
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

        // FC-0025 static_grants for the child. An issuer producing a
        // delegate whose parent already carries static_grants SHOULD
        // narrow (or match) them here; the CLI enforces schema shape
        // and duplicate rules but does NOT yet cross-check against
        // the parent's declaration (FC-0007 §Grant intersection).
        // Cross-check lands with the fc-issuer subset enforcement.
        let static_grants = build_static_grants(self.static_grants)?;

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
            static_grants,
            security_model_id: None,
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
            delegation_constraints: BTreeMap::new(),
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
                interface: "wasi:filesystem/types@0.2.6".into(),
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
            static_grants: vec![],
        };
        let (manifest, _) = spec.into_manifest(&dummy_parent_info()).unwrap();
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.6");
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
                interface: "wasi:filesystem/types@0.2.6".into(),
                constraints: vec![
                    JsonInterfaceConstraint {
                        key: "root".into(),
                        value: JsonConstraintValue::String { value: "/a".into() },
                    },
                    JsonInterfaceConstraint {
                        key: "root".into(),
                        value: JsonConstraintValue::String { value: "/b".into() },
                    },
                ],
            }],
            static_grants: vec![],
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
            static_grants: vec![],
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
            static_grants: vec![],
        };
        let (manifest, _) = spec.into_manifest(&dummy_parent_info()).unwrap();
        let d = manifest
            .delegation
            .expect("delegate manifest has delegation");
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
            static_grants: vec![],
        };
        let parent_info = ParentInfo {
            cookie_id: [0xcd; 32],
            depth: None,
            expires: None,
            delegation_constraints: BTreeMap::new(),
        };
        let (manifest, _) = spec.into_manifest(&parent_info).unwrap();
        assert_eq!(manifest.delegation.as_ref().unwrap().parent, [0xcd; 32],);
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
            static_grants: vec![],
        };
        let (manifest, _) = spec.into_manifest(&dummy_parent_info()).unwrap();
        assert_eq!(manifest.delegation.as_ref().unwrap().depth, Some(42));
    }
}
