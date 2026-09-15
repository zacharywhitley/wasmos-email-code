//! Implementation of `fc issue`.
//!
//! `fc issue` is the reference producer path: it consumes a JSON
//! manifest description, a signing key chosen by `--algorithm`
//! (Ed25519 by default; ES256, ES384, or PS256 also accepted),
//! assembles the FC-0002 envelope via [`fc_issuer::issue`], and writes
//! the envelope bytes to a caller-chosen path.
//!
//! ## Algorithms
//!
//! FC-0006 §Registered algorithms names the four COSE algorithms this
//! subcommand accepts on `--algorithm`. Match is case-insensitive; the
//! canonical form is lower-case.
//!
//! | `--algorithm` | Backend                                      | `--signer` accepts                             |
//! |---------------|----------------------------------------------|------------------------------------------------|
//! | `eddsa`       | [`fc_signer_software::Ed25519Signer`]        | 32-byte Ed25519 seed (RFC 8032 §5.1.5).        |
//! | `es256`       | [`fc_signer_software::Es256Signer`]          | PKCS#8 DER P-256 private key, or 32-byte scalar. |
//! | `es384`       | [`fc_signer_software::Es384Signer`]          | PKCS#8 DER P-384 private key, or 48-byte scalar. |
//! | `ps256`       | [`fc_signer_software::RsaPssSigner`]         | PKCS#8 DER RSA private key ≥ 3072 bits.        |
//!
//! Every algorithm accepts its material in three shapes:
//!
//! 1. **Inline hex on the command line** — the `--signer` argument
//!    is entirely composed of hex nibbles (even length) and does not
//!    resolve to a file on disk. Decoded to bytes and then handed to
//!    the per-algorithm parser.
//! 2. **A path to a hex-encoded file** — the file's UTF-8 contents
//!    are trimmed and decoded as hex.
//! 3. **A path to a raw-bytes file** — the file's bytes are handed
//!    directly to the per-algorithm parser. Used for the raw
//!    Ed25519 seed and raw ECDSA scalar forms.
//!
//! For ES256 / ES384 the decoded bytes are first tried against
//! `SecretKey::from_pkcs8_der` (the canonical form); if that fails
//! and the byte length matches the raw-scalar size, the bytes are
//! interpreted as a big-endian scalar. This mirrors the Ed25519
//! raw-seed path and makes small deterministic test vectors easy to
//! write.
//!
//! ## Manifest source
//!
//! `--manifest <path>` reads the JSON payload off disk. A bare
//! `--manifest -` reads the payload from stdin until EOF, capped at
//! 8 MiB by default so a runaway producer cannot exhaust the CLI's
//! address space. `--manifest-cap <BYTES>` overrides that default
//! (valid range: `0 < cap <= 1 GiB`); out-of-range values surface as
//! [`ExitCode::Config`]. The stdin path unlocks pipelines like
//! `terraform show -json … | fc issue --manifest -` without requiring
//! the producer to write to a temporary file. An empty stdin (the
//! writer closed without sending anything) surfaces as
//! [`ExitCode::Framing`] with a diagnostic pointing at the producer
//! half of the pipe.
//!
//! ## JSON manifest schema
//!
//! The producer JSON is intentionally a light dressing on top of
//! [`fc_manifest::Manifest`]. Every field maps directly to its Rust
//! counterpart; missing required fields surface as
//! [`ExitCode::Framing`] with a diagnostic naming the offending field.
//!
//! ```json
//! {
//!   "issuer":     { "kind": "did-web", "value": "auth.example.com" },
//!   "issued":     1789430400,
//!   "expires":    1789516800,
//!   "attributes": [
//!     { "key": "fc.audience",
//!       "value": { "kind": "string", "value": "internal-docs" } }
//!   ],
//!   "components": [
//!     { "id":     "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
//!       "name":   "policy",
//!       "role":   "verify",
//!       "source": { "kind": "oci", "ref": "oci://registry/example:1.0" } }
//!   ],
//!   "delegation": { "parent": "…hex…", "depth": 1 },
//!   "constraints": []
//! }
//! ```
//!
//! - `issuer.kind` is one of `did-web`, `did-key`, `spiffe`, or
//!   `opaque`.
//! - `attributes[]` populate the manifest's `metadata` bag. Value kinds
//!   are `string`, `integer`, `boolean`, `bytes-hex`, `list-string`.
//! - `components[].role` is one of `verify`, `produce`, `explain`,
//!   `delegate`, `authorize`.
//! - `components[].source` is either `{ "kind": "inline-hex", "data": … }`
//!   (bytes ride in the envelope's component bag) or
//!   `{ "kind": "oci", "ref": … }` (referenced by URL). `components[].id`
//!   for inline sources MUST equal the SHA-256 of `data`.
//! - `delegation.parent` and `components[].id` are 64-hex-char strings.
//! - `constraints[]` is accepted in the JSON so that operators can
//!   forward-declare it, but the field is not yet wired into the
//!   manifest schema; a non-empty array is currently rejected.
//! - `delegation_constraints[]` attaches per-interface FC-0009
//!   §Narrowing constraints to a **root** cookie. The same shape
//!   `fc delegate` accepts — each entry names a canonical WIT interface
//!   (`namespace:package/interface@version`) and a list of typed
//!   `(key, value)` constraints. Value kinds are `string`, `integer`,
//!   `boolean`, `bytes-hex`, `list-string`. Root cookies have no parent
//!   to narrow from, so `fc issue` only enforces schema shape; a
//!   downstream `fc delegate` step intersects this set with any
//!   additional narrowing the delegate declares.
//!
//! ## `--dry-run`
//!
//! `--dry-run` short-circuits the shipping path just before signing:
//! the JSON manifest is fully parsed and schema-validated, the
//! `--signer` material is loaded (so an unreadable key surfaces as
//! [`ExitCode::Config`] up-front), and a human-readable summary is
//! written to stdout. No envelope is assembled and `--output` is
//! left untouched — a stderr note names the ignored path so a CI job
//! learns which flag it can drop. The exit codes are identical to the
//! non-dry-run path: 0 on success, [`ExitCode::Config`] (65) for a
//! signer parse failure, [`ExitCode::Framing`] (64) for a JSON parse
//! or schema failure.
//!
//! ## Exit codes
//!
//! - [`ExitCode::Allow`] (0) on success.
//! - [`ExitCode::Config`] (65) when the signing key cannot be loaded
//!   or is malformed for the selected algorithm. This includes an
//!   unknown / unsupported `--algorithm` value (surfaced through clap
//!   as exit 2, or through the loader as `Config` if the enum ever
//!   accepts a value the loader cannot map).
//! - [`ExitCode::Framing`] (64) when the JSON manifest is malformed or
//!   the issuer refuses to sign (schema / bag-integrity failures).
//! - [`ExitCode::IssueOutput`] (71) when writing the envelope bytes to
//!   `--output` fails.
//!
//! The output path is chosen by the operator; every write goes through
//! `std::fs::write`, so a directory create-required parent must exist
//! already.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use fc_issuer::IssuerError;
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, DelegationRecord, Manifest, MetadataValue,
    Principal, COMPONENT_ID_LEN, MANIFEST_VERSION,
};
use serde::Deserialize;
use thiserror::Error;

use crate::json_constraints::{
    build_delegation_constraints, build_static_grants, JsonDelegationConstraint, JsonStaticGrant,
};
use crate::signing_common::{
    load_signer, parse_security_model_id, read_manifest_bytes, resolve_manifest_cap,
};
use crate::{ExitCode, IssueArgs, SignerAlgorithm};

/// Run `fc issue`. Returns the exit code.
///
/// Steps:
///
/// 1. Read and parse the JSON manifest description.
/// 2. Materialise the [`fc_manifest::Manifest`] and the embedded-
///    component bag from that description.
/// 3. Apply `--issued-at`, if supplied.
/// 4. Load the signing key from `--signer` according to `--algorithm`.
/// 5. Call [`fc_issuer::issue`] to assemble the envelope bytes.
/// 6. Write the bytes to `--output`.
pub fn run(args: &IssueArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    // 0. Resolve the effective stdin manifest cap. The check runs
    //    before any manifest read so an out-of-range `--manifest-cap`
    //    fails loudly even when `--manifest` is a filesystem path (the
    //    flag is ignored on that branch, but the range check surfaces
    //    a typo up-front rather than deferring it to the next `-`
    //    invocation).
    let manifest_cap = match resolve_manifest_cap(args.manifest_cap) {
        Ok(cap) => cap,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue: {e}");
            return ExitCode::Config;
        }
    };

    // 1 + 2. Load and parse the JSON manifest into an in-memory Manifest.
    //
    // `--manifest`, `--signer`, and `--output` are all marked
    // `required = true` on `IssueArgs` so clap rejects the invocation
    // as a usage error (exit 2) when they are missing. The `Option`
    // wrapping exists only so `subcommand_negates_reqs` can skip those
    // checks when `fc issue policy` is used instead. The `expect`
    // calls below are therefore unreachable in the manifest-path arm
    // of `run` — clap has already gated them.
    let manifest_path = args
        .manifest
        .as_ref()
        .expect("clap required --manifest when no subcommand is used");
    let output_path = args
        .output
        .as_ref()
        .expect("clap required --output when no subcommand is used");
    let signer_arg = args
        .signer
        .as_ref()
        .expect("clap required --signer when no subcommand is used");
    let (mut manifest, bag) = match load_manifest(manifest_path, manifest_cap) {
        Ok(v) => v,
        Err(IssueError::Framing(msg)) => {
            let _ = writeln!(stderr, "fc issue: {msg}");
            return ExitCode::Framing;
        }
        Err(IssueError::Config(msg)) => {
            let _ = writeln!(stderr, "fc issue: {msg}");
            return ExitCode::Config;
        }
        Err(IssueError::IssueOutput(msg)) => {
            let _ = writeln!(stderr, "fc issue: {msg}");
            return ExitCode::IssueOutput;
        }
    };

    // 3. Apply --issued-at when set. It's an explicit override; a
    //    JSON manifest that also supplies `issued` loses.
    if let Some(ts) = args.issued_at {
        manifest.issued = ts;
    }

    // 3b. FC-0031 §6 — apply --security-model when set. Overrides
    //     whatever the JSON manifest declared. A malformed hex value
    //     surfaces as Config (65) here, before the signer is
    //     touched, so a CI misconfiguration fails fast.
    if let Some(raw) = args.security_model.as_deref() {
        match parse_security_model_id(raw) {
            Ok(id) => manifest.security_model_id = Some(id),
            Err(e) => {
                let _ = writeln!(stderr, "fc issue: --security-model: {e}");
                return ExitCode::Config;
            }
        }
    }

    // 4. Load the signing key from --signer. The dispatch is one
    //    step out of `run` so the top-level function stays a flat
    //    six-step outline.
    //
    //    A --dry-run invocation still runs this step: the caller wants
    //    to know at CI time that the key material is loadable, not just
    //    that the manifest parses. Signer-loading is where an
    //    unreadable / wrong-length / wrong-shape key surfaces as
    //    Config (65); deferring it to a later `fc issue` invocation
    //    would defeat the point of a dry run.
    let signer = match load_signer(args.algorithm, signer_arg, manifest.issuer.clone()) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue: signer: {e}");
            return ExitCode::Config;
        }
    };

    // 4b. Dry-run branch. Print the human-readable summary and exit
    //     before any signing / output write happens. The signer was
    //     loaded above solely to validate the material; nothing signs.
    if args.dry_run {
        // `--output` is a required flag on this subcommand (clap enforces
        // presence), so if we made it here the caller supplied a path.
        // The diagnostic is stderr-only (not an error) and names the
        // ignored path so an operator wiring a CI job sees exactly which
        // file they can drop from the invocation.
        let _ = writeln!(
            stderr,
            "fc issue: --dry-run: ignoring --output {} (no envelope will be written)",
            output_path.display(),
        );
        // Loading the signer above materialised the key; dropping it
        // here without invoking `sign` guarantees no signature is
        // produced and makes the "loaded but unused" intent explicit.
        drop(signer);
        write_issue_dry_run_summary(stdout, &manifest, &bag, args.algorithm);
        return ExitCode::Allow;
    }

    // 5. Assemble the envelope through fc_issuer.
    let bytes = match fc_issuer::issue(&manifest, &bag, signer.as_ref()) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue: assemble: {e}");
            return exit_code_for_issuer(&e);
        }
    };

    // 6. Write the bytes out. This is a distinct exit code so an
    //    operator can wire disk-full / permission errors to a
    //    dedicated retry path.
    if let Err(e) = std::fs::write(output_path, &bytes) {
        let _ = writeln!(
            stderr,
            "fc issue: writing output {}: {e}",
            output_path.display(),
        );
        return ExitCode::IssueOutput;
    }

    let _ = writeln!(
        stdout,
        "fc issue: wrote {} bytes to {}",
        bytes.len(),
        output_path.display(),
    );
    ExitCode::Allow
}

/// Format a [`Principal`] for the dry-run summary: `"did-web
/// auth.example.com"` etc. Distinct from any wire-form serialiser so a
/// future rewording of the summary does not accidentally shift the
/// on-wire principal encoding.
///
/// FC-0021 makes [`Principal`] an open `(scheme, value)` tuple. The
/// four historical FC-0003 schemes render as their traditional
/// hyphenated tokens (`did-web`, `did-key`, `spiffe`, `opaque`) so the
/// dry-run text stays byte-identical to the pre-wave output; any other
/// scheme is echoed verbatim.
pub(crate) fn format_principal_kv(p: &Principal) -> (String, &str) {
    let kind = match p.scheme.as_str() {
        "did:web" => "did-web".to_string(),
        "did:key" => "did-key".to_string(),
        "spiffe" => "spiffe".to_string(),
        "opaque" => "opaque".to_string(),
        // TODO: `PrincipalResolver` currently exposes only `scheme()`
        // and `resolve()`; if it later grows a preferred CLI rendering
        // per registered scheme, plumb it in here. Until then, echo
        // the scheme verbatim so an operator can still see what was
        // on the wire.
        other => other.to_string(),
    };
    (kind, p.value.as_str())
}

/// Count of components whose source references an external OCI or HTTPS
/// registry — these are the ones an operator will need to make
/// available at verification time. Kept out of the JSON validation
/// path itself so a fresh source variant lands cleanly.
pub(crate) fn external_source_count(manifest: &Manifest) -> usize {
    manifest
        .components
        .iter()
        .filter(|c| !matches!(c.source, ComponentSource::Embedded))
        .count()
}

/// Write the human-readable `fc issue --dry-run` summary to `stdout`.
///
/// The summary is deliberately terse and one-line-per-field so a CI job
/// can grep it for a specific value without spelunking through JSON.
/// Every field on the manifest that the JSON producer could have set
/// gets a line — including derived facts (cookie id, signer principal)
/// so the operator can compare a manifest change to the previous run
/// without decoding the resulting envelope.
///
/// Any `oci://` / `https://` component source produces a warning line,
/// because those references would need to resolve at verification time
/// and the CLI cannot tell here whether they will.
pub(crate) fn write_issue_dry_run_summary(
    stdout: &mut dyn Write,
    manifest: &Manifest,
    bag: &BTreeMap<[u8; 32], Vec<u8>>,
    algorithm: SignerAlgorithm,
) {
    let _ = writeln!(stdout, "fc issue: --dry-run: manifest validated");
    let (kind, value) = format_principal_kv(&manifest.issuer);
    let _ = writeln!(stdout, "  issuer            : {kind} {value}");
    let _ = writeln!(stdout, "  issued            : {}", manifest.issued);
    match manifest.expires {
        Some(e) => {
            let _ = writeln!(stdout, "  expires           : {e}");
        }
        None => {
            let _ = writeln!(stdout, "  expires           : (unset)");
        }
    }
    let _ = writeln!(stdout, "  attributes        : {}", manifest.metadata.len());
    let _ = writeln!(
        stdout,
        "  components        : {}",
        manifest.components.len()
    );
    let _ = writeln!(stdout, "  embedded bytes    : {} entries", bag.len());
    match &manifest.delegation {
        Some(d) => {
            let _ = writeln!(stdout, "  delegation parent : {}", hex::encode(d.parent),);
            match d.depth {
                Some(depth) => {
                    let _ = writeln!(stdout, "  delegation depth  : {depth}");
                }
                None => {
                    let _ = writeln!(stdout, "  delegation depth  : (unset)");
                }
            }
        }
        None => {
            let _ = writeln!(stdout, "  delegation        : (root cookie)");
        }
    }
    let _ = writeln!(
        stdout,
        "  constraint sets   : {}",
        manifest.delegation_constraints.len(),
    );
    let _ = writeln!(
        stdout,
        "  cookie_id         : {}",
        hex::encode(manifest.cookie_id()),
    );
    let _ = writeln!(
        stdout,
        "  signer            : {} (algorithm {})",
        {
            let (kind, value) = format_principal_kv(&manifest.issuer);
            format!("{kind} {value}")
        },
        algorithm.canonical_name(),
    );

    // Warnings. A component source that points at OCI / HTTPS will need
    // to resolve at verification time; the CLI cannot check that from a
    // dry run and calls it out explicitly so the operator does not
    // discover the missing registry hop only after a downstream
    // `fc verify` fails.
    let external = external_source_count(manifest);
    if external > 0 {
        let _ = writeln!(
            stdout,
            "  warning           : {external} component source(s) reference an external registry (oci / https) — resolution is deferred to verification time",
        );
    }
}

/// Read and decode the JSON manifest description at `path`.
///
/// `path` accepts the same `-`-means-stdin convention every UNIX tool
/// uses; the shared reader in [`crate::signing_common::read_manifest_bytes`]
/// enforces the stdin cap (`cap` — the caller-resolved
/// `--manifest-cap` value or the 8 MiB default) and surfaces the
/// "empty stdin" case as a Framing diagnostic so pipelines like
/// `terraform show -json … | fc issue --manifest -` fail with a
/// human-readable message rather than a silent zero-length JSON parse.
///
/// Returns the [`Manifest`] plus the embedded-component bag ready to
/// hand to [`fc_issuer::issue`]. A missing required field is surfaced
/// as [`IssueError::Framing`] with a diagnostic naming the field.
fn load_manifest(
    path: &Path,
    cap: usize,
) -> Result<(Manifest, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
    let bytes = read_manifest_bytes(path, cap).map_err(|e| IssueError::Framing(e.to_string()))?;
    let json: JsonManifest = serde_json::from_slice(&bytes)
        .map_err(|e| IssueError::Framing(format!("parsing manifest JSON: {e}")))?;
    json.into_manifest()
}

/// Bridge an [`IssuerError`] into the corresponding CLI exit code.
///
/// Every error the issuer surfaces is either a manifest / bag /
/// signer failure (all Framing), or a signer backend failure (also
/// Framing — the seed decoded cleanly, so any downstream signing
/// failure is a schema-shape issue).
fn exit_code_for_issuer(_err: &IssuerError) -> ExitCode {
    ExitCode::Framing
}

/// Internal error surface for the load-manifest → manifest+bag path.
///
/// Every variant is projected onto exactly one [`ExitCode`] by the
/// top-level `run` dispatcher. Only [`IssueError::Framing`] fires
/// today; [`IssueError::Config`] and [`IssueError::IssueOutput`] exist
/// so future validation stages can route those categories through the
/// same helper without an ABI-shaped break.
///
/// `pub(crate)` so `fc delegate` can share the "framing-shaped
/// diagnostic bubbles up through here" convention when it forwards a
/// [`build_components`] / [`build_metadata`] failure through its own
/// error surface.
#[derive(Debug, Error)]
#[allow(dead_code)]
pub(crate) enum IssueError {
    #[error("{0}")]
    Framing(String),
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    IssueOutput(String),
}

// ─── JSON schema ────────────────────────────────────────────────────

/// Top-level JSON manifest description consumed by `fc issue`.
///
/// `#[serde(deny_unknown_fields)]` keeps typos loud: an operator who
/// writes `attribute` for `attributes` gets a hard error rather than a
/// silently-empty metadata bag.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonManifest {
    issuer: JsonPrincipal,
    #[serde(default)]
    issued: Option<i64>,
    #[serde(default)]
    expires: Option<i64>,
    #[serde(default)]
    attributes: Vec<JsonAttribute>,
    #[serde(default)]
    components: Vec<JsonComponent>,
    #[serde(default)]
    delegation: Option<JsonDelegation>,
    #[serde(default)]
    constraints: Vec<JsonConstraint>,
    /// Per-interface FC-0009 narrowing constraints attached to a root
    /// cookie. Same JSON shape `fc delegate` accepts; the CLI only
    /// enforces schema shape here (no widening check exists for a root
    /// cookie because there is no parent to widen against).
    #[serde(default, rename = "delegation_constraints")]
    delegation_constraints: Vec<JsonDelegationConstraint>,
    /// FC-0025 static grant declarations. When non-empty, populated
    /// into `Manifest::static_grants` so verifiers that cannot execute
    /// authorize components (e.g. fc-admission running as a
    /// WebAssembly guest) can read the grant set directly. An empty
    /// array is treated as "no declaration" — semantically identical
    /// to omitting the field.
    #[serde(default, rename = "static_grants")]
    static_grants: Vec<JsonStaticGrant>,
}

impl JsonManifest {
    fn into_manifest(self) -> Result<(Manifest, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
        // The Manifest struct requires `issued`; if the JSON omits it
        // AND the caller did not pass --issued-at, we default to
        // wall-clock time. `run` will still overlay --issued-at after
        // we return, so `now` here is the last-resort default.
        let issued = self.issued.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });

        let issuer = self.issuer.into_principal()?;

        // Reject constraints[] when non-empty — the runtime does not
        // yet consume this field, so silently discarding would let an
        // operator ship a "constrained" cookie that carries no
        // constraint at all.
        if !self.constraints.is_empty() {
            return Err(IssueError::Framing(
                "constraints[] is not yet supported by `fc issue` (leave the array empty for now)"
                    .to_string(),
            ));
        }

        let (components, bag) = build_components(self.components)?;

        let metadata = build_metadata(self.attributes)?;

        let delegation = match self.delegation {
            Some(d) => Some(d.into_record()?),
            None => None,
        };

        // Root cookies can ship pre-narrowed by declaring
        // `delegation_constraints[]` up front. Because there is no
        // parent to widen from, the CLI only enforces schema shape;
        // downstream `fc delegate` runs then intersect these with any
        // additional narrowing per FC-0009 §Narrowing constraints.
        let delegation_constraints = build_delegation_constraints(self.delegation_constraints)?;

        // FC-0025 static_grants. Absent JSON array = None on the
        // manifest = "run authorize components" (existing behaviour);
        // non-empty array populates Some(map). The distinction is
        // load-bearing per FC-0025 § Verifier semantics — fc-admission
        // and other component-less verifiers reject cookies without
        // static_grants.
        let static_grants = build_static_grants(self.static_grants)?;

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer,
            issued,
            not_before: None,
            expires: self.expires,
            nonce: None,
            components,
            graph: None,
            delegation,
            metadata,
            delegation_constraints,
            static_grants,
            security_model_id: None,
        };
        Ok((manifest, bag))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonPrincipal {
    pub kind: String,
    pub value: String,
}

impl JsonPrincipal {
    pub(crate) fn into_principal(self) -> Result<Principal, IssueError> {
        // The CLI JSON schema uses hyphenated tokens (`did-web`,
        // `did-key`) for keys that would be awkward with colons.
        // Every accepted token maps to one of the FC-0021 default
        // schemes; anything else is a schema violation the CLI
        // surfaces up-front.
        Ok(match self.kind.as_str() {
            "did-web" => Principal::did_web(self.value),
            "did-key" => Principal::did_key(self.value),
            "spiffe" => Principal::spiffe(self.value),
            "opaque" => Principal::opaque(self.value),
            other => {
                return Err(IssueError::Framing(format!(
                    "unknown issuer.kind `{other}` (expected did-web, did-key, spiffe, or opaque)"
                )))
            }
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonAttribute {
    pub key: String,
    pub value: JsonAttrValue,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum JsonAttrValue {
    String { value: String },
    Integer { value: i128 },
    Boolean { value: bool },
    BytesHex { value: String },
    ListString { value: Vec<String> },
}

impl JsonAttrValue {
    pub(crate) fn into_metadata(self) -> Result<MetadataValue, IssueError> {
        Ok(match self {
            JsonAttrValue::String { value } => MetadataValue::Text(value),
            JsonAttrValue::Integer { value } => MetadataValue::Int(value),
            JsonAttrValue::Boolean { value } => MetadataValue::Bool(value),
            JsonAttrValue::BytesHex { value } => {
                let bytes = hex::decode(&value).map_err(|e| {
                    IssueError::Framing(format!("attribute value bytes-hex decode: {e}"))
                })?;
                MetadataValue::Bytes(bytes)
            }
            JsonAttrValue::ListString { value } => {
                MetadataValue::Array(value.into_iter().map(MetadataValue::Text).collect())
            }
        })
    }
}

pub(crate) fn build_metadata(
    attrs: Vec<JsonAttribute>,
) -> Result<BTreeMap<String, MetadataValue>, IssueError> {
    let mut out: BTreeMap<String, MetadataValue> = BTreeMap::new();
    for attr in attrs {
        if out.contains_key(&attr.key) {
            return Err(IssueError::Framing(format!(
                "duplicate attribute key `{}`",
                attr.key,
            )));
        }
        out.insert(attr.key, attr.value.into_metadata()?);
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonComponent {
    pub id: String,
    pub role: String,
    pub source: JsonComponentSource,
    /// Component name for logs / graphs. Required by
    /// [`ComponentDecl`], so the CLI enforces it — omitting `name`
    /// surfaces as a Framing error via serde.
    pub name: String,
    #[serde(default)]
    pub imports: Vec<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub consumes: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum JsonComponentSource {
    InlineHex {
        data: String,
    },
    Oci {
        #[serde(rename = "ref")]
        reference: String,
    },
}

pub(crate) fn build_components(
    components: Vec<JsonComponent>,
) -> Result<(Vec<ComponentDecl>, BTreeMap<[u8; 32], Vec<u8>>), IssueError> {
    let mut decls = Vec::with_capacity(components.len());
    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    for comp in components {
        let id = decode_hex_id(&comp.id, "components[].id")?;
        let role = match comp.role.as_str() {
            "verify" => ComponentRole::Verify,
            "produce" => ComponentRole::Produce,
            "explain" => ComponentRole::Explain,
            "delegate" => ComponentRole::Delegate,
            "authorize" => ComponentRole::Authorize,
            other => {
                return Err(IssueError::Framing(format!(
                    "unknown components[].role `{other}`"
                )))
            }
        };
        let source = match comp.source {
            JsonComponentSource::InlineHex { data } => {
                let raw = hex::decode(&data).map_err(|e| {
                    IssueError::Framing(format!("components[].source.data hex decode: {e}"))
                })?;
                bag.insert(id, raw);
                ComponentSource::Embedded
            }
            JsonComponentSource::Oci { reference } => ComponentSource::Oci(reference),
        };
        decls.push(ComponentDecl {
            id,
            name: comp.name,
            role,
            source,
            imports: comp.imports,
            provides: comp.provides,
            consumes: comp.consumes,
            config: BTreeMap::new(),
        });
    }
    Ok((decls, bag))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonDelegation {
    parent: String,
    #[serde(default)]
    depth: Option<u32>,
}

impl JsonDelegation {
    fn into_record(self) -> Result<DelegationRecord, IssueError> {
        let parent = decode_hex_id(&self.parent, "delegation.parent")?;
        Ok(DelegationRecord {
            parent,
            via: Vec::new(),
            depth: self.depth.map(|d| d as u64),
        })
    }
}

/// Currently unused — `constraints[]` is accepted in JSON for
/// forward-compatibility but rejected if non-empty.
#[derive(Debug, Deserialize)]
struct JsonConstraint {
    #[allow(dead_code)]
    interface: String,
}

pub(crate) fn decode_hex_id(hex_str: &str, field: &'static str) -> Result<[u8; 32], IssueError> {
    let raw = hex::decode(hex_str)
        .map_err(|e| IssueError::Framing(format!("{field} hex decode: {e}")))?;
    if raw.len() != COMPONENT_ID_LEN {
        return Err(IssueError::Framing(format!(
            "{field} must be {COMPONENT_ID_LEN} bytes ({} hex chars), got {} bytes",
            COMPONENT_ID_LEN * 2,
            raw.len(),
        )));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&raw);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_kind_projection_covers_all_principals() {
        let cases = [
            ("did-web", "a.example.com"),
            ("did-key", "z6MkExample"),
            ("spiffe", "spiffe://example.com/x"),
            ("opaque", "legacy"),
        ];
        for (kind, value) in cases {
            let p = JsonPrincipal {
                kind: kind.to_string(),
                value: value.to_string(),
            }
            .into_principal()
            .expect("valid kind");
            // FC-0021: Principal is an open (scheme, value) struct.
            // The colon-form scheme maps back to the hyphenated CLI
            // token; this is the JSON-input round trip only.
            let returned_kind = match p.scheme.as_str() {
                "did:web" => "did-web",
                "did:key" => "did-key",
                "spiffe" => "spiffe",
                "opaque" => "opaque",
                other => panic!("unexpected scheme {other}"),
            };
            assert_eq!(returned_kind, kind);
            assert_eq!(p.value, value);
        }
    }

    #[test]
    fn attr_value_projection_covers_all_kinds() {
        assert!(matches!(
            JsonAttrValue::String { value: "hi".into() }
                .into_metadata()
                .unwrap(),
            MetadataValue::Text(_),
        ));
        assert!(matches!(
            JsonAttrValue::Integer { value: -7 }
                .into_metadata()
                .unwrap(),
            MetadataValue::Int(-7),
        ));
        assert!(matches!(
            JsonAttrValue::Boolean { value: true }
                .into_metadata()
                .unwrap(),
            MetadataValue::Bool(true),
        ));
        assert!(matches!(
            JsonAttrValue::BytesHex {
                value: "deadbeef".into(),
            }
            .into_metadata()
            .unwrap(),
            MetadataValue::Bytes(_),
        ));
        assert!(matches!(
            JsonAttrValue::ListString {
                value: vec!["a".into(), "b".into()],
            }
            .into_metadata()
            .unwrap(),
            MetadataValue::Array(_),
        ));
    }

    #[test]
    fn build_metadata_rejects_duplicate_keys() {
        let attrs = vec![
            JsonAttribute {
                key: "k".into(),
                value: JsonAttrValue::String { value: "a".into() },
            },
            JsonAttribute {
                key: "k".into(),
                value: JsonAttrValue::String { value: "b".into() },
            },
        ];
        let err = build_metadata(attrs).unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref m) if m.contains("duplicate")),
            "expected duplicate-key framing error, got {err:?}",
        );
    }

    #[test]
    fn constraints_non_empty_is_rejected() {
        let m = JsonManifest {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "auth.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            delegation: None,
            constraints: vec![JsonConstraint {
                interface: "fortunecookie:core/verify".into(),
            }],
            delegation_constraints: vec![],
            static_grants: vec![],
        };
        let err = m.into_manifest().unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("constraints")),
            "expected constraints-related framing error, got {err:?}",
        );
    }

    #[test]
    fn delegation_constraints_on_root_manifest_are_projected() {
        // Root cookies ship pre-narrowed by supplying
        // `delegation_constraints[]` on the JSON input. The CLI only
        // enforces schema shape here; no widening check runs because
        // there is no parent to widen against.
        use crate::json_constraints::{JsonConstraintValue, JsonInterfaceConstraint};
        use fc_manifest::{Constraint, InterfaceId};

        let m = JsonManifest {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "auth.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            delegation: None,
            constraints: vec![],
            delegation_constraints: vec![JsonDelegationConstraint {
                interface: "wasi:filesystem/types@0.2.3".into(),
                constraints: vec![JsonInterfaceConstraint {
                    key: "root".into(),
                    value: JsonConstraintValue::String {
                        value: "/allowed".into(),
                    },
                }],
            }],
            static_grants: vec![],
        };
        let (manifest, _) = m.into_manifest().unwrap();
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let list = manifest
            .delegation_constraints
            .get(&iface)
            .expect("root manifest carries the interface");
        assert!(list
            .iter()
            .any(|c| matches!(c, Constraint::StringValue(k, v) if k == "root" && v == "/allowed")));
    }

    #[test]
    fn malformed_delegation_constraints_interface_is_framing() {
        // A malformed interface id — no `:` separator, no `/`, no `@`
        // — surfaces as IssueError::Framing (mapped to exit 64 by the
        // top-level `run` dispatcher).
        let m = JsonManifest {
            issuer: JsonPrincipal {
                kind: "did-web".into(),
                value: "auth.example.com".into(),
            },
            issued: Some(0),
            expires: None,
            attributes: vec![],
            components: vec![],
            delegation: None,
            constraints: vec![],
            delegation_constraints: vec![JsonDelegationConstraint {
                interface: "not-canonical".into(),
                constraints: vec![],
            }],
            static_grants: vec![],
        };
        let err = m.into_manifest().unwrap_err();
        assert!(
            matches!(err, IssueError::Framing(ref s) if s.contains("interface")),
            "expected interface-parse framing error, got {err:?}",
        );
    }

    #[test]
    fn inline_hex_component_populates_bag() {
        let comp = JsonComponent {
            id: hex::encode(fc_artifact::component_id(b"hello")),
            role: "verify".into(),
            source: JsonComponentSource::InlineHex {
                data: hex::encode(b"hello"),
            },
            name: "greeter".into(),
            imports: vec![],
            provides: vec![],
            consumes: vec![],
        };
        let (decls, bag) = build_components(vec![comp]).expect("build");
        assert_eq!(decls.len(), 1);
        assert_eq!(bag.len(), 1);
        // The bag key is the SHA-256 of the inline bytes.
        let (k, v) = bag.into_iter().next().unwrap();
        assert_eq!(v, b"hello".to_vec());
        assert_eq!(k, fc_artifact::component_id(b"hello"));
    }

    #[test]
    fn missing_issuer_field_projects_to_framing() {
        // serde surfaces the missing field; we want that path to
        // route through IssueError::Framing rather than panic.
        let json = "{}";
        let err = serde_json::from_str::<JsonManifest>(json).unwrap_err();
        // Just confirm the JSON parse fails — the run path already
        // wraps this into IssueError::Framing (see load_manifest).
        assert!(err.to_string().to_lowercase().contains("issuer"));
    }
}
