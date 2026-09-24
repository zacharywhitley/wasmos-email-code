//! FortuneCookie `fc` command-line tool.
//!
//! Normative reference: FC-0012 (Reference Runtime) §CLI.
//!
//! This crate ships the `fc` binary. Version `0.1` implements the
//! subset of FC-0012 §CLI that does not require a working signature
//! backend:
//!
//! * [`fc inspect`](Command::Inspect) — parse an `.fc` envelope and
//!   dump its manifest, signer table, and component list. **Does not
//!   verify.**
//! * [`fc verify`](Command::Verify) — a placeholder that performs
//!   structural checks only. The `fc-verify` crate that will do the
//!   real Stage-1 + Stage-2 verification is not yet present in this
//!   worktree; when it lands, this subcommand routes through it and
//!   emits exit codes per the FC-0012 §CLI table
//!   ([`ExitCode`]).
//! * [`fc conform`](Command::Conform) — emit the machine-readable
//!   conformance statement (FC-0012 §Conformance statement).
//! * [`fc issue`](Command::Issue) — assemble a `.fc` envelope from a
//!   JSON manifest description plus a signing key. Ed25519 (the
//!   FC-0006 default) is selected out of the box; the same subcommand
//!   also accepts `--algorithm es256`, `es384`, or `ps256` for the
//!   other FC-0006 registered algorithms.
//!
//! Everything is exposed as a library so integration tests can drive
//! the CLI in-process. The `fc` binary is a two-line wrapper around
//! [`run_from_env`].
//!
//! ## Exit-code contract
//!
//! FC-0012 §CLI table reserves distinct exit codes for allow / deny /
//! abstain / challenge / framing / config / revocation. Callers can
//! remap the "middle-ground" outcomes with `--abstain-as` and
//! `--challenge-as` when running `fc verify`; the mapping is applied
//! by [`ExitCode::apply_mapping`].

#![deny(missing_docs)]

use std::path::PathBuf;

use clap::{ArgAction, Parser, Subcommand, ValueEnum};

pub mod audit;
pub mod authz;
pub mod conform;
pub mod delegate;
pub mod inspect;
pub mod issue;
pub mod issue_policy;
mod json_constraints;
pub mod revocation;
pub mod revoke;
mod signing_common;
pub mod trust_config_resolver;
pub mod verify;

/// Top-level CLI parser.
#[derive(Debug, Parser)]
#[command(
    name = "fc",
    version,
    about = "FortuneCookie CLI — inspect, verify, and report conformance for .fc artifacts (FC-0012 §CLI)."
)]
pub struct Cli {
    /// Subcommand to run.
    #[command(subcommand)]
    pub command: Command,
}

/// One of the FC-0012 §CLI subcommands. The scaffold implements the
/// three that do not require a working signature backend, plus the
/// `revoke` family that drives `fc-revocation`.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Verify a `.fc` artifact. Structural-only in this scaffold; the
    /// full policy verifier lands with `fc-verify`.
    Verify(VerifyArgs),
    /// Parse and dump a `.fc` artifact for human inspection.
    Inspect(InspectArgs),
    /// Emit the reference runtime's conformance statement.
    Conform,
    /// Poll a revocation URL or inspect a persisted cache.
    #[command(subcommand)]
    Revoke(RevokeCommand),
    /// FC-0024 § CLI revocation subcommand tree: fetch / list /
    /// inspect against the FC-0024 § Cache directory layout
    /// (`<cache_root>/revocations/<issuer-fingerprint>/current.fcrev`).
    /// Complements the FC-0012 `fc revoke` publish-side surface
    /// above.
    #[command(subcommand)]
    Revocation(RevocationCommand),
    /// Tail or summarise a persisted fc-audit-secure-log audit trail.
    #[command(subcommand)]
    Audit(AuditCommand),
    /// Assemble a signed `.fc` envelope from a JSON manifest description
    /// plus an Ed25519 signing seed.
    Issue(IssueArgs),
    /// Assemble a signed delegate `.fc` envelope from a parent envelope
    /// plus a JSON delegation spec plus a signing key.
    Delegate(DelegateArgs),
    /// FC-0029 §17 durable-request query — enumerate, filter, or
    /// inspect authorization requests in a persisted store.
    #[command(subcommand)]
    Request(RequestCommand),
    /// FC-0029 §17 — submit a satisfied value for a requirement on
    /// a Waiting authorization request. Reads / mutates a store
    /// file directly.
    Respond(authz::RespondArgs),
}

/// Subcommands under `fc request`.
#[derive(Debug, Subcommand)]
pub enum RequestCommand {
    /// List the requests in a store, optionally filtered to those
    /// currently Waiting.
    List(authz::RequestListArgs),
}

/// Subcommands under `fc revoke`.
///
/// The two operations are deliberately split: `poll` is a network-facing
/// side effect (fetch, verify, merge into cache) while `show` is a
/// read-only dump of the cache file. Keeping them separate lets an
/// operator run `show` in an audit context without any risk of writing.
#[derive(Debug, Subcommand)]
pub enum RevokeCommand {
    /// Fetch a `.fcrev` revocation set from a URL, verify it against the
    /// trust store, and merge it into the on-disk cache.
    Poll(RevokePollArgs),
    /// Print the persisted [`fc_revocation::RevocationCache`] as a
    /// human-readable table.
    Show(RevokeShowArgs),
}

/// Arguments for `fc revoke poll`.
#[derive(Debug, Parser)]
pub struct RevokePollArgs {
    /// URL to fetch. HTTP GET is issued exactly once per invocation.
    #[arg(long, value_name = "URL")]
    pub url: String,
    /// Path to an `fc-trust-store` TOML file. Trusted signers here
    /// authenticate the fetched `.fcrev` envelope.
    #[arg(long, value_name = "PATH")]
    pub trust_store: PathBuf,
    /// Path to the cache file on disk. Created if it does not exist.
    #[arg(long, value_name = "PATH")]
    pub cache: PathBuf,
    /// Per-request timeout in seconds. Defaults to 10.
    #[arg(long, value_name = "SECS", default_value_t = 10)]
    pub timeout_secs: u64,
}

/// Arguments for `fc revoke show`.
#[derive(Debug, Parser)]
pub struct RevokeShowArgs {
    /// Path to the cache file on disk.
    #[arg(long, value_name = "PATH")]
    pub cache: PathBuf,
}

/// FC-0024 § CLI revocation subcommand tree.
///
/// Operates on the directory-shaped operational cache
/// (`<cache_root>/revocations/<issuer-fingerprint>/current.fcrev`)
/// that [`fc_revocation::FsRevocationStore`] owns. Distinct from
/// the FC-0012 `revoke` command family above, which drives the
/// portable Appendix-A single-file cache and issuer publishing.
#[derive(Debug, Subcommand)]
pub enum RevocationCommand {
    /// HTTP GET a `.fcrev` URL, verify its COSE signature against a
    /// trust store, and persist the envelope bytes into the
    /// filesystem-shaped operational cache. Mirrors
    /// `fc revoke poll` but writes the FC-0024 directory layout
    /// instead of the single-file Appendix-A blob.
    Fetch(RevocationFetchArgs),
    /// Walk `<cache_root>/revocations/` and print one line per
    /// persisted issuer summarising the current revocation set.
    List(RevocationListArgs),
    /// Human-readable dump of a single `.fcrev` envelope file.
    /// Does not consult any trust store; signature verification is
    /// out of scope for `inspect`.
    Inspect(RevocationInspectArgs),
}

/// Arguments for `fc revocation fetch`.
#[derive(Debug, Parser)]
pub struct RevocationFetchArgs {
    /// URL to fetch. HTTP GET is issued exactly once per invocation.
    #[arg(long, value_name = "URL")]
    pub url: String,
    /// Path to an `fc-trust-store` TOML file. Trusted signers here
    /// authenticate the fetched `.fcrev` envelope.
    #[arg(long, value_name = "PATH")]
    pub trust_store: PathBuf,
    /// Root of the FC-0024 § Cache directory layout — the parent
    /// of the `revocations/` subdirectory the store manages.
    #[arg(long, value_name = "PATH")]
    pub cache_root: PathBuf,
    /// Per-request timeout in seconds. Defaults to 10.
    #[arg(long, value_name = "SECS", default_value_t = 10)]
    pub timeout_secs: u64,
    /// When set, additionally retain the fetched envelope at
    /// `<cache_root>/revocations/<fingerprint>/history/<epoch>.fcrev`
    /// so a later operator can walk the history. Off by default
    /// (FC-0024 makes history retention optional).
    #[arg(long, action = ArgAction::SetTrue)]
    pub keep_history: bool,
}

/// Arguments for `fc revocation list`.
#[derive(Debug, Parser)]
pub struct RevocationListArgs {
    /// Root of the FC-0024 § Cache directory layout. A fresh
    /// directory (or a missing one) prints nothing and exits 0.
    #[arg(long, value_name = "PATH")]
    pub cache_root: PathBuf,
    /// Emit one JSON object per issuer instead of the default
    /// human-readable table. The object shape is
    /// `{"fingerprint": "<hex>", "issuer_scheme", "issuer_value",
    /// "epoch", "issued", "expires", "entries"}`.
    #[arg(long, action = ArgAction::SetTrue)]
    pub json: bool,
}

/// Arguments for `fc revocation inspect`.
#[derive(Debug, Parser)]
pub struct RevocationInspectArgs {
    /// Path to the `.fcrev` envelope file.
    pub path: PathBuf,
    /// Emit the parsed set as a JSON object instead of the default
    /// human-readable dump.
    #[arg(long, action = ArgAction::SetTrue)]
    pub json: bool,
}

/// Subcommands under `fc audit`.
///
/// `tail` streams events out of a persistent audit-log source and
/// prints one line per event, mirroring the shape most operators
/// already know from `tail -f` on a plain log file. `summarise`
/// prints one line per closed segment — the primary Phase-2
/// integrity checkpoint an offline auditor cares about — including
/// the Merkle root that pins the segment.
#[derive(Debug, Subcommand)]
pub enum AuditCommand {
    /// Stream audit events from a persisted source, one line per event.
    Tail(AuditTailArgs),
    /// Print a per-segment summary of a persisted audit source.
    Summarise(AuditSummariseArgs),
}

/// Arguments for `fc audit tail`.
///
/// `--source` points at whatever the runtime's `fc-audit-secure-log`
/// sink wrote to — the Phase-1 SQLite backend
/// (`secure-log-sqlite::SqliteSecureLogStore`) is the shipping
/// reference format. A directory-shaped store would use the same
/// flag with a different path.
#[derive(Debug, Parser)]
pub struct AuditTailArgs {
    /// Path to the persistent audit-log source.
    #[arg(long, value_name = "PATH")]
    pub source: PathBuf,
    /// After reaching end-of-log, keep polling for new events instead
    /// of exiting. Mirrors `tail -f`.
    #[arg(long, action = ArgAction::SetTrue)]
    pub follow: bool,
    /// Poll interval used in `--follow` mode, in milliseconds.
    /// Ignored when `--follow` is unset.
    #[arg(long, value_name = "MS", default_value_t = 500)]
    pub follow_interval_ms: u64,
    /// Only print events whose closed segment id is at least `N`.
    /// Events still in the open (unclosed) segment are treated as
    /// segment id `u64::MAX` — they always pass the lower bound but
    /// only pass an `--to-segment` filter when it is omitted.
    #[arg(long = "from-segment", value_name = "N")]
    pub from_segment: Option<u64>,
    /// Only print events whose closed segment id is at most `N`.
    #[arg(long = "to-segment", value_name = "N")]
    pub to_segment: Option<u64>,
}

/// Arguments for `fc audit summarise`.
#[derive(Debug, Parser)]
pub struct AuditSummariseArgs {
    /// Path to the persistent audit-log source.
    #[arg(long, value_name = "PATH")]
    pub source: PathBuf,
}

/// Arguments for `fc verify`.
#[derive(Debug, Parser)]
pub struct VerifyArgs {
    /// Path to the `.fc` artifact to verify.
    pub artifact: PathBuf,
    /// Emit the result as a JSON object on stdout.
    #[arg(long, action = ArgAction::SetTrue)]
    pub json: bool,
    /// Remap the `abstain` outcome for the exit code.
    #[arg(long, value_enum)]
    pub abstain_as: Option<AbstainMap>,
    /// Remap the `challenge` outcome for the exit code.
    #[arg(long, value_enum)]
    pub challenge_as: Option<ChallengeMap>,
    /// Optional path to a `fc-trust-store` TOML file. When set, the
    /// verifier's trust posture is *replaced* by the loaded entries and
    /// cryptographic verification is required. When unset, the CLI
    /// keeps its scaffold auto-trust posture (every signer accepted).
    #[arg(long, value_name = "PATH")]
    pub trust_config: Option<PathBuf>,
    /// Parent `.fc` envelope to feed the delegation-chain resolver.
    ///
    /// Repeatable — every `--parent-envelope` accumulates into a
    /// content-addressed in-memory pool (see
    /// [`fc_verify::MemoryParentSource`]). When the artifact under
    /// verification is a delegate cookie, the verifier walks its
    /// `delegation.parent` chain by cookie id against this pool. Non-
    /// delegate artifacts ignore the flag.
    ///
    /// Envelopes are loaded eagerly — a parse or I/O failure surfaces
    /// as [`ExitCode::Framing`] before verification runs, keeping
    /// operator-facing errors close to their cause.
    #[arg(long = "parent-envelope", value_name = "PATH")]
    pub parent_envelopes: Vec<PathBuf>,
    /// Override [`fc_verify::VerifierBuilder::max_delegation_depth`].
    ///
    /// The default is inherited from `fc-verify`
    /// ([`fc_verify::DEFAULT_MAX_DELEGATION_DEPTH`]). Setting `0`
    /// rejects every delegate — root cookies (which never carry a
    /// delegation record) verify unaffected.
    #[arg(long = "max-delegation-depth", value_name = "N")]
    pub max_delegation_depth: Option<u32>,
}

/// Arguments for `fc issue`.
///
/// The subcommand is the reference producer path: read a JSON
/// manifest description from `--manifest`, load a signing key from
/// `--signer` (either hex on the command line or a file path pointing
/// at hex text or raw bytes), assemble the FC-0002 envelope through
/// [`fc_issuer::issue`], and write the bytes to `--output`.
///
/// `--algorithm` picks the FC-0006 registered algorithm to sign with;
/// the encoding accepted for `--signer` depends on the algorithm (see
/// [`SignerAlgorithm`]). `--issued-at` overrides the manifest's
/// `issued` field with a specific POSIX time. When omitted, the
/// current wall-clock time is used only if the JSON manifest itself
/// omits `issued`; a JSON value takes precedence over "now" but not
/// over an explicit `--issued-at`.
///
/// ## Subcommands
///
/// `fc issue` doubles as a subcommand parent for operator-facing
/// shortcuts that share the signing plumbing but preset the manifest
/// shape. Today only [`IssueSubcommand::Policy`] is registered — see
/// [`crate::issue_policy`] for the wasmos policy-cookie surface. When a
/// subcommand is present the top-level `--manifest` / `--signer` /
/// `--output` flags are unrequired (clap's `subcommand_negates_reqs`)
/// and the subcommand's own flags drive the run.
#[derive(Debug, Parser)]
#[command(subcommand_negates_reqs = true, args_conflicts_with_subcommands = true)]
pub struct IssueArgs {
    /// Optional subcommand. When present, the flags below are unused
    /// and the subcommand's own arguments drive the signing path.
    /// Today only `policy` is registered — see [`crate::issue_policy`].
    #[command(subcommand)]
    pub subcommand: Option<IssueSubcommand>,
    /// Path to a JSON manifest description. Schema is documented in
    /// FC-0012 §`fc issue`. A bare `-` reads the JSON from stdin
    /// until EOF (8 MiB default cap; override with `--manifest-cap`);
    /// useful for pipelines like
    /// `terraform show -json … | fc issue --manifest -`.
    //
    // Wrapped in `Option` (with `required = true`) so clap's
    // `subcommand_negates_reqs` can skip the required-check when a
    // subcommand is present. The manifest-flow branch of `run`
    // unwraps this — clap's required-check keeps the invocation
    // honest when no subcommand is used.
    #[arg(long, value_name = "PATH_OR_DASH", required = true)]
    pub manifest: Option<PathBuf>,
    /// Override the stdin manifest cap, in bytes. Applies only when
    /// `--manifest` is `-`; ignored when `--manifest` is a filesystem
    /// path (the OS's own file-size limits already gate that branch).
    /// Valid range: `0 < cap <= 1 GiB` (1_073_741_824 bytes). Out-of-
    /// range values surface as `ExitCode::Config` (65). When omitted,
    /// the default cap of 8 MiB applies. See FC-0020 §The 8 MiB
    /// payload cap for the rationale.
    #[arg(long = "manifest-cap", value_name = "BYTES")]
    pub manifest_cap: Option<usize>,
    /// COSE algorithm to sign with. Case-insensitive. See
    /// [`SignerAlgorithm`] for the accepted values and the encoding
    /// each one expects for `--signer`.
    #[arg(
        long,
        value_name = "ALG",
        value_enum,
        default_value_t = SignerAlgorithm::Eddsa,
        ignore_case = true,
    )]
    pub algorithm: SignerAlgorithm,
    /// Signing key material. The interpretation is algorithm-specific:
    ///
    /// * `eddsa` — a 32-byte Ed25519 seed as 64 hex chars inline or as
    ///   a file (hex text or 32 raw bytes).
    /// * `es256` — a PKCS#8 DER-encoded P-256 private key (hex inline
    ///   or in a file) or a 32-byte raw scalar (hex inline or in a
    ///   file).
    /// * `es384` — a PKCS#8 DER-encoded P-384 private key or a 48-byte
    ///   raw scalar, either form as above.
    /// * `ps256` — a PKCS#8 DER-encoded RSA private key of at least
    ///   3072 bits (FC-0006 §Registered algorithms).
    #[arg(long, value_name = "KEY_OR_PATH", required = true)]
    pub signer: Option<String>,
    /// Path to write the resulting `.fc` envelope bytes.
    #[arg(long, value_name = "PATH", required = true)]
    pub output: Option<PathBuf>,
    /// Optional POSIX timestamp to stamp onto the manifest's `issued`
    /// field. Overrides any `issued` value present in the JSON.
    #[arg(long = "issued-at", value_name = "UNIX_TS")]
    pub issued_at: Option<i64>,
    /// Validate the JSON manifest and preview what would be signed
    /// **without** producing a `.fc` envelope. Useful for CI validation,
    /// previewing changes, and JSON-schema drift detection.
    ///
    /// When set, `fc issue` reads and parses the manifest exactly as it
    /// would in the shipping path (same schema, same field-level
    /// validation), loads the `--signer` material (so an unreadable key
    /// still fails with [`ExitCode::Config`] up-front), then prints a
    /// human-readable summary to stdout: the fields the JSON specified,
    /// the computed cookie id (SHA-256 of the canonical manifest —
    /// [`fc_manifest::Manifest::cookie_id`]), the signer principal, and
    /// any warnings.
    ///
    /// No envelope is assembled and no bytes are written. If `--output`
    /// is also supplied, a diagnostic naming the ignored path is printed
    /// to stderr (not an error). Exit codes match the non-dry-run path:
    /// 0 on success, [`ExitCode::Config`] (65) for a signer parse
    /// failure, [`ExitCode::Framing`] (64) for a JSON parse or schema
    /// failure.
    #[arg(long = "dry-run", action = ArgAction::SetTrue)]
    pub dry_run: bool,
    /// FC-0031 §6 — bind the manifest to a specific compiled
    /// security model.
    ///
    /// Accepts a 64-character hex string (the SHA-256 digest surfaced
    /// as `Manifest.security_model_id`). Overrides any value carried
    /// on the JSON manifest. Omitting the flag leaves
    /// `security_model_id` at whatever the JSON declared (typically
    /// `None`). An invalid-length or non-hex value surfaces as
    /// [`ExitCode::Config`] (65).
    #[arg(long = "security-model", value_name = "HEX_ID")]
    pub security_model: Option<String>,
}

/// Subcommands nested under `fc issue`.
///
/// Each variant is a shortcut that presets the manifest shape and
/// shares the signing plumbing with `fc issue`. Today only `policy`
/// is registered; future shortcuts (e.g. `fc issue attest`) can land
/// as siblings without touching the top-level [`Command`] enum.
#[derive(Debug, Subcommand)]
pub enum IssueSubcommand {
    /// Assemble a wasmos-shaped policy cookie from a compact menu
    /// spec, an anchor signing key, and an FC-issuer principal.
    /// See [`crate::issue_policy`] for the JSON menu schema and the
    /// output cookie layout.
    Policy(IssuePolicyArgs),
}

/// Arguments for `fc issue policy`.
///
/// The subcommand takes a compact menu spec (`--menu`), the anchor
/// signing key (`--anchor-key`), the FC-issuer principal that the
/// admission runtime should honour (`--issuer-principal`), an
/// expiration timestamp (`--expires`), and an output path (`--out`).
/// See [`crate::issue_policy`] for the JSON menu schema and the
/// resulting cookie's layout.
#[derive(Debug, Parser)]
pub struct IssuePolicyArgs {
    /// Path to a JSON menu spec describing the interfaces + operations
    /// + optional constraints the policy grants. See
    /// [`crate::issue_policy`] for the schema.
    #[arg(long, value_name = "PATH")]
    pub menu: PathBuf,
    /// Anchor signing key material. Same three-shape interpretation
    /// `fc issue --signer` accepts: 64-char inline hex, hex-encoded
    /// file, or raw-bytes file. Interpreted per `--algorithm`.
    #[arg(long = "anchor-key", value_name = "KEY_OR_PATH")]
    pub anchor_key: String,
    /// FC-issuer principal that the emitted policy cookie authorises
    /// as the downstream signer, in colon-form (e.g.
    /// `did:key:z6Mk…`, `did:web:issuer.example`, `spiffe://…`,
    /// `opaque:legacy`). Recorded on the manifest until a real static
    /// delegate component lands (see [`crate::issue_policy`]).
    #[arg(long = "issuer-principal", value_name = "PRINCIPAL")]
    pub issuer_principal: String,
    /// POSIX timestamp at which the cookie expires. Required — a
    /// wasmos policy cookie is expected to have a bounded lifetime.
    #[arg(long, value_name = "UNIX_TS")]
    pub expires: i64,
    /// Path to write the resulting `.fc` policy-cookie envelope
    /// bytes.
    #[arg(long, value_name = "PATH")]
    pub out: PathBuf,
    /// COSE algorithm to sign with. Case-insensitive; same value set
    /// `fc issue --algorithm` accepts.
    #[arg(
        long,
        value_name = "ALG",
        value_enum,
        default_value_t = SignerAlgorithm::Eddsa,
        ignore_case = true,
    )]
    pub algorithm: SignerAlgorithm,
    /// Optional POSIX timestamp for the manifest's `issued` field.
    /// Defaults to wall-clock time.
    #[arg(long = "issued-at", value_name = "UNIX_TS")]
    pub issued_at: Option<i64>,
}

/// Arguments for `fc delegate`.
///
/// Mirrors [`IssueArgs`] flag-for-flag so an operator learning one
/// producer subcommand learns the other. The added `--parent` flag
/// points at the parent `.fc` envelope whose cookie id the delegate
/// attenuates; every other flag has the identical meaning it does on
/// `fc issue`. See [`crate::delegate`] for the JSON delegation-spec
/// schema.
#[derive(Debug, Parser)]
pub struct DelegateArgs {
    /// Path to the parent `.fc` envelope. Loaded via
    /// [`fc_artifact::Envelope::parse`]; a framing or manifest-decode
    /// failure surfaces as [`ExitCode::Framing`] before the JSON spec
    /// is consulted.
    #[arg(long, value_name = "PATH")]
    pub parent: std::path::PathBuf,
    /// Path to a JSON delegation-spec description. Schema is documented
    /// in FC-0012 §`fc delegate`. A bare `-` reads the JSON from stdin
    /// until EOF (8 MiB default cap; override with `--manifest-cap`);
    /// useful for pipelines like
    /// `jq -c '.delegate' spec.json | fc delegate --manifest -`.
    #[arg(long, value_name = "PATH_OR_DASH")]
    pub manifest: PathBuf,
    /// Override the stdin manifest cap, in bytes. Applies only when
    /// `--manifest` is `-`; ignored when `--manifest` is a filesystem
    /// path. Valid range: `0 < cap <= 1 GiB` (1_073_741_824 bytes).
    /// Out-of-range values surface as `ExitCode::Config` (65). When
    /// omitted, the default cap of 8 MiB applies. See FC-0020 §The 8
    /// MiB payload cap for the rationale.
    #[arg(long = "manifest-cap", value_name = "BYTES")]
    pub manifest_cap: Option<usize>,
    /// COSE algorithm to sign with. Case-insensitive. See
    /// [`SignerAlgorithm`] for the accepted values and the encoding
    /// each one expects for `--signer`.
    #[arg(
        long,
        value_name = "ALG",
        value_enum,
        default_value_t = SignerAlgorithm::Eddsa,
        ignore_case = true,
    )]
    pub algorithm: SignerAlgorithm,
    /// Signing key material. Interpretation is algorithm-specific;
    /// identical to `fc issue --signer`.
    #[arg(long, value_name = "KEY_OR_PATH")]
    pub signer: String,
    /// Path to write the resulting delegate `.fc` envelope bytes.
    #[arg(long, value_name = "PATH")]
    pub output: PathBuf,
    /// Optional POSIX timestamp to stamp onto the manifest's `issued`
    /// field. Overrides any `issued` value present in the JSON.
    #[arg(long = "issued-at", value_name = "UNIX_TS")]
    pub issued_at: Option<i64>,
    /// Validate the parent envelope and JSON delegation spec, preview
    /// the intersection of parent + child `delegation_constraints[]`
    /// against FC-0009 §Narrowing, and print what the resulting child
    /// cookie id / delegation depth would be — **without** producing a
    /// signed delegate envelope. Useful for CI validation, previewing
    /// changes, and JSON-schema drift detection.
    ///
    /// When set, `fc delegate` runs every check the shipping path runs
    /// (framing, manifest schema, `--issued-at` overlay, `expires`
    /// attenuation guard, `--signer` material loadable) and then prints
    /// a human-readable summary to stdout: the parent envelope's cookie
    /// id, the child's computed cookie id, the delegation depth, the
    /// signer principal, the outcome of the constraint-intersection
    /// check, and any warnings.
    ///
    /// No envelope is assembled and no bytes are written. If `--output`
    /// is also supplied, a diagnostic naming the ignored path is printed
    /// to stderr (not an error). Exit codes match the non-dry-run path:
    /// 0 on success, [`ExitCode::Config`] (65) for a signer parse
    /// failure, [`ExitCode::Framing`] (64) for a parent-envelope parse
    /// failure, a JSON parse failure, or a widening rejection.
    #[arg(long = "dry-run", action = ArgAction::SetTrue)]
    pub dry_run: bool,
    /// FC-0031 §6 — bind the delegate manifest to a specific compiled
    /// security model.
    ///
    /// Same shape as `fc issue --security-model`: a 64-character hex
    /// ModelId. Fc-issuer's delegation-time check will reject a value
    /// that differs from the parent's declared id; omit the flag to
    /// inherit the parent's id (or `None` on a pre-FC-0031 chain).
    #[arg(long = "security-model", value_name = "HEX_ID")]
    pub security_model: Option<String>,
}

/// FC-0006 registered algorithm chosen by `--algorithm`.
///
/// The FC-0006 registered set at revision 0.1 is exactly these four
/// entries. The `clap` parse is case-insensitive; the canonical form
/// on the wire (and in help text) is lowercase for consistency with
/// how the CLI writes other enum-shaped flags. `--algorithm` defaults
/// to [`SignerAlgorithm::Eddsa`] to preserve the pre-existing
/// `fc issue` behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SignerAlgorithm {
    /// EdDSA (Ed25519). COSE alg id `-8`. The FC-0012 default.
    #[value(name = "eddsa", alias = "ed25519")]
    Eddsa,
    /// ES256 — ECDSA on P-256 with SHA-256. COSE alg id `-7`.
    #[value(name = "es256")]
    Es256,
    /// ES384 — ECDSA on P-384 with SHA-384. COSE alg id `-35`.
    #[value(name = "es384")]
    Es384,
    /// PS256 — RSA-PSS with SHA-256. COSE alg id `-37`. Modulus width
    /// MUST be at least 3072 bits per FC-0006.
    #[value(name = "ps256")]
    Ps256,
}

impl SignerAlgorithm {
    /// Lower-case canonical name suitable for stderr diagnostics and
    /// the enumerated list [`issue::run`] emits when a caller supplies
    /// an unknown value. Kept as a method rather than a `Display` impl
    /// so callers can format around it without pulling in `Display`.
    pub fn canonical_name(self) -> &'static str {
        match self {
            SignerAlgorithm::Eddsa => "eddsa",
            SignerAlgorithm::Es256 => "es256",
            SignerAlgorithm::Es384 => "es384",
            SignerAlgorithm::Ps256 => "ps256",
        }
    }

    /// The exhaustive list of accepted `--algorithm` values, in the
    /// canonical order the CLI's help text prints them. Consumed by
    /// [`issue::run`]'s error message when a caller passes an unknown
    /// value.
    pub const ALL: &'static [SignerAlgorithm] = &[
        SignerAlgorithm::Eddsa,
        SignerAlgorithm::Es256,
        SignerAlgorithm::Es384,
        SignerAlgorithm::Ps256,
    ];
}

/// Arguments for `fc inspect`.
#[derive(Debug, Parser)]
pub struct InspectArgs {
    /// Path to the `.fc` artifact to dump.
    pub artifact: PathBuf,
    /// Emit the dump as a JSON object on stdout.
    #[arg(long, action = ArgAction::SetTrue)]
    pub json: bool,
}

/// Policies for `--abstain-as`. `Abstain` is the FC-0012 default and
/// keeps the exit code at 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AbstainMap {
    /// Remap `abstain` to `allow` (exit 0).
    Allow,
    /// Remap `abstain` to `deny` (exit 1).
    Deny,
    /// Keep `abstain` as `abstain` (exit 2). This is the default.
    Abstain,
}

/// Policies for `--challenge-as`. `Challenge` is the FC-0012 default
/// and keeps the exit code at 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ChallengeMap {
    /// Remap `challenge` to `allow` (exit 0).
    Allow,
    /// Remap `challenge` to `deny` (exit 1).
    Deny,
    /// Keep `challenge` as `challenge` (exit 3). This is the default.
    Challenge,
}

/// Exit codes surfaced by the `fc` binary.
///
/// Per FC-0012 §CLI:
///
/// | Code | Meaning                                            |
/// | ---- | -------------------------------------------------- |
/// | 0    | Decision `allow`.                                  |
/// | 1    | Decision `deny`.                                   |
/// | 2    | Decision `abstain` (inconclusive).                 |
/// | 3    | Decision `challenge` (evidence requested).         |
/// | 64   | Framing / signature / manifest / resolution error. |
/// | 65   | Configuration or trust-policy loading failed.      |
/// | 66   | Revocation error (FC-0013 §Freshness modes).       |
/// | 67   | Revocation HTTP transport / status error.          |
/// | 68   | Revocation on-disk cache I/O error.                |
/// | 69   | Audit source I/O error (fc audit tail/summarise).  |
/// | 70   | Audit event parse error.                           |
/// | 71   | Issue-output error (fc issue could not write out). |
/// | 72   | Delegate-output error (fc delegate could not write out). |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExitCode {
    /// Underlying decision was `allow`.
    Allow = 0,
    /// Underlying decision was `deny`.
    Deny = 1,
    /// Underlying decision was `abstain`.
    Abstain = 2,
    /// Underlying decision was `challenge`.
    Challenge = 3,
    /// Framing / signature / manifest / resolution error.
    Framing = 64,
    /// Configuration or trust-policy loading failed.
    Config = 65,
    /// Revocation error — untrusted issuer, expired set, or another
    /// FC-0013 §Freshness-modes rejection.
    Revocation = 66,
    /// Revocation HTTP transport error: connection refused, DNS
    /// failure, non-2xx status, or a body that exceeds
    /// [`fc_revocation::MAX_BODY_BYTES`]. Kept distinct from
    /// [`Self::Revocation`] so operators can wire a retry loop
    /// exclusively to transport hiccups.
    RevocationHttp = 67,
    /// Revocation cache I/O error — the on-disk cache file could not
    /// be read, written, or parsed. Distinct from [`Self::Config`]:
    /// the trust store is the config half; the cache is state the
    /// runtime owns.
    RevocationCacheIo = 68,
    /// Audit source I/O error — the persistent audit-log source could
    /// not be opened, iterated, or read. Kept distinct from
    /// [`Self::AuditParse`] so an operator's retry loop can
    /// distinguish a broken file handle from a corrupted event body.
    AuditSourceIo = 69,
    /// Audit event parse error — an entry payload could not be
    /// decoded into an [`fc_audit::AuditEvent`]. The tail command
    /// keeps going through the remaining events but surfaces this
    /// code once at least one payload failed to decode, so an
    /// operator sees a broken audit shape without silently dropping.
    AuditParse = 70,
    /// `fc issue` could not write its output envelope to disk. The
    /// manifest and signature layers succeeded; only the final
    /// filesystem write failed. Kept distinct from [`Self::Framing`]
    /// so operators can wire a retry loop off transient disk errors
    /// without swallowing schema-level manifest failures.
    IssueOutput = 71,
    /// `fc delegate` could not write its output envelope to disk. The
    /// parent parse, manifest schema, attenuation check, and signing
    /// layer all succeeded; only the final filesystem write failed.
    /// Kept distinct from [`Self::IssueOutput`] so a shell wrapper can
    /// tell the two producer subcommands apart when they fail on the
    /// same class of transient disk error.
    DelegateOutput = 72,
}

impl ExitCode {
    /// Apply the CLI's `--abstain-as` and `--challenge-as` remapping to
    /// a decision-shaped exit code.
    ///
    /// Non-decision exit codes (framing, config, revocation) pass
    /// through unchanged: the remapping table only projects the
    /// "middle-ground" decisions onto the two-way outcome that shell
    /// pipelines want.
    ///
    /// This is a pure function on the exit-code enum so both `main`
    /// and the unit tests can exercise it directly.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_cli::{ExitCode, AbstainMap, ChallengeMap};
    /// assert_eq!(
    ///     ExitCode::Abstain.apply_mapping(Some(AbstainMap::Deny), None),
    ///     ExitCode::Deny,
    /// );
    /// assert_eq!(
    ///     ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Allow)),
    ///     ExitCode::Allow,
    /// );
    /// // Errors are not remapped.
    /// assert_eq!(
    ///     ExitCode::Framing.apply_mapping(Some(AbstainMap::Deny), Some(ChallengeMap::Deny)),
    ///     ExitCode::Framing,
    /// );
    /// ```
    pub fn apply_mapping(
        self,
        abstain_as: Option<AbstainMap>,
        challenge_as: Option<ChallengeMap>,
    ) -> ExitCode {
        match self {
            ExitCode::Abstain => match abstain_as.unwrap_or(AbstainMap::Abstain) {
                AbstainMap::Allow => ExitCode::Allow,
                AbstainMap::Deny => ExitCode::Deny,
                AbstainMap::Abstain => ExitCode::Abstain,
            },
            ExitCode::Challenge => match challenge_as.unwrap_or(ChallengeMap::Challenge) {
                ChallengeMap::Allow => ExitCode::Allow,
                ChallengeMap::Deny => ExitCode::Deny,
                ChallengeMap::Challenge => ExitCode::Challenge,
            },
            other => other,
        }
    }

    /// The raw `i32` process exit code.
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Parse [`std::env::args_os`] and dispatch to a subcommand. Returns
/// the exit code the process should terminate with.
pub fn run_from_env() -> ExitCode {
    let cli = Cli::parse();
    run(cli, &mut std::io::stdout(), &mut std::io::stderr())
}

/// Dispatch a parsed [`Cli`] to its subcommand.
///
/// `stdout` and `stderr` are threaded through explicitly so the
/// integration tests can capture output in-process without spawning a
/// subprocess (though the top-level tests still use `assert_cmd`).
pub fn run(cli: Cli, stdout: &mut dyn std::io::Write, stderr: &mut dyn std::io::Write) -> ExitCode {
    match cli.command {
        Command::Verify(args) => verify::run(&args, stdout, stderr),
        Command::Inspect(args) => inspect::run(&args, stdout, stderr),
        Command::Conform => conform::run(stdout, stderr),
        Command::Revoke(RevokeCommand::Poll(args)) => revoke::run_poll(&args, stdout, stderr),
        Command::Revoke(RevokeCommand::Show(args)) => revoke::run_show(&args, stdout, stderr),
        Command::Revocation(RevocationCommand::Fetch(args)) => {
            revocation::run_fetch(&args, stdout, stderr)
        }
        Command::Revocation(RevocationCommand::List(args)) => {
            revocation::run_list(&args, stdout, stderr)
        }
        Command::Revocation(RevocationCommand::Inspect(args)) => {
            revocation::run_inspect(&args, stdout, stderr)
        }
        Command::Audit(AuditCommand::Tail(args)) => audit::run_tail(&args, stdout, stderr),
        Command::Audit(AuditCommand::Summarise(args)) => {
            audit::run_summarise(&args, stdout, stderr)
        }
        Command::Issue(args) => match args.subcommand {
            Some(IssueSubcommand::Policy(policy)) => issue_policy::run(&policy, stdout, stderr),
            None => issue::run(&args, stdout, stderr),
        },
        Command::Delegate(args) => delegate::run(&args, stdout, stderr),
        Command::Request(RequestCommand::List(args)) => {
            authz::run_list(&args, stdout, stderr)
        }
        Command::Respond(args) => authz::run_respond(&args, stdout, stderr),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_values_pin_fc0012_cli_table() {
        assert_eq!(ExitCode::Allow.as_i32(), 0);
        assert_eq!(ExitCode::Deny.as_i32(), 1);
        assert_eq!(ExitCode::Abstain.as_i32(), 2);
        assert_eq!(ExitCode::Challenge.as_i32(), 3);
        assert_eq!(ExitCode::Framing.as_i32(), 64);
        assert_eq!(ExitCode::Config.as_i32(), 65);
        assert_eq!(ExitCode::Revocation.as_i32(), 66);
    }

    #[test]
    fn default_mapping_is_identity_on_decisions() {
        for code in [
            ExitCode::Allow,
            ExitCode::Deny,
            ExitCode::Abstain,
            ExitCode::Challenge,
        ] {
            assert_eq!(code.apply_mapping(None, None), code);
        }
    }

    #[test]
    fn abstain_remap_targets_the_three_outcomes() {
        assert_eq!(
            ExitCode::Abstain.apply_mapping(Some(AbstainMap::Allow), None),
            ExitCode::Allow,
        );
        assert_eq!(
            ExitCode::Abstain.apply_mapping(Some(AbstainMap::Deny), None),
            ExitCode::Deny,
        );
        assert_eq!(
            ExitCode::Abstain.apply_mapping(Some(AbstainMap::Abstain), None),
            ExitCode::Abstain,
        );
    }

    #[test]
    fn challenge_remap_targets_the_three_outcomes() {
        assert_eq!(
            ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Allow)),
            ExitCode::Allow,
        );
        assert_eq!(
            ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Deny)),
            ExitCode::Deny,
        );
        assert_eq!(
            ExitCode::Challenge.apply_mapping(None, Some(ChallengeMap::Challenge)),
            ExitCode::Challenge,
        );
    }

    #[test]
    fn remap_does_not_cross_decision_categories() {
        // --abstain-as leaves challenge alone; --challenge-as leaves
        // abstain alone.
        assert_eq!(
            ExitCode::Challenge.apply_mapping(Some(AbstainMap::Deny), None),
            ExitCode::Challenge,
        );
        assert_eq!(
            ExitCode::Abstain.apply_mapping(None, Some(ChallengeMap::Deny)),
            ExitCode::Abstain,
        );
    }

    #[test]
    fn error_codes_never_remap() {
        for err in [
            ExitCode::Framing,
            ExitCode::Config,
            ExitCode::Revocation,
            ExitCode::RevocationHttp,
            ExitCode::RevocationCacheIo,
            ExitCode::AuditSourceIo,
            ExitCode::AuditParse,
            ExitCode::IssueOutput,
            ExitCode::DelegateOutput,
        ] {
            assert_eq!(
                err.apply_mapping(Some(AbstainMap::Allow), Some(ChallengeMap::Allow)),
                err,
            );
            assert_eq!(
                err.apply_mapping(Some(AbstainMap::Deny), Some(ChallengeMap::Deny)),
                err,
            );
        }
    }

    #[test]
    fn revocation_exit_codes_are_distinct() {
        assert_eq!(ExitCode::RevocationHttp.as_i32(), 67);
        assert_eq!(ExitCode::RevocationCacheIo.as_i32(), 68);
    }

    #[test]
    fn audit_exit_codes_pin_the_extension_slots() {
        // Nothing else in the FC-0012 table currently occupies 69/70;
        // pinning both makes it obvious when a future spec revision
        // wants to reuse them.
        assert_eq!(ExitCode::AuditSourceIo.as_i32(), 69);
        assert_eq!(ExitCode::AuditParse.as_i32(), 70);
    }

    #[test]
    fn issue_output_exit_code_pins_the_71_slot() {
        // FC-0012 reserves 71 exclusively for `fc issue`'s output-write
        // failure. Pinning the numeric value here catches a stray
        // reshuffle of the enum's declaration order.
        assert_eq!(ExitCode::IssueOutput.as_i32(), 71);
    }

    #[test]
    fn delegate_output_exit_code_pins_the_72_slot() {
        // FC-0012 reserves 72 exclusively for `fc delegate`'s output-
        // write failure. Kept adjacent to `IssueOutput` so a future
        // spec revision that shifts the producer surface stays visible
        // as a single-slot move rather than two independent renames.
        assert_eq!(ExitCode::DelegateOutput.as_i32(), 72);
    }
}
