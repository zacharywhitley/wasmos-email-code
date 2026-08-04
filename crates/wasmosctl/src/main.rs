//! `wasmosctl` — the operator control-plane CLI. First subcommand
//! set is `audit ...`, driving the ADR-0020 `wasmos:secure-log`
//! control interface either against a caller-supplied `.wasm`
//! provider component OR directly against the native
//! `secure-log`/`secure-log-sqlite` Rust API. See
//! `crates/wasmosctl/src/lib.rs` for the wasm-side client wrapper and
//! `crates/wasmosctl/src/native_backend.rs` for the native one; this
//! file is the clap surface + human-oriented output formatting +
//! backend dispatch.
//!
//! # Backend selection (implicit)
//!
//! - `--provider <path.wasm>` present (or `WASMOS_SECURE_LOG_ADMIN`)
//!   → wasm backend (composed-provider path, capability enforcement,
//!   tenant scoping).
//! - `--provider` absent → native backend (direct in-process access
//!   to secure-log's Rust API; does NOT enforce capability grants —
//!   see `native_backend.rs` for the trust posture).

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Args, Parser, Subcommand, ValueEnum};

use wasmosctl::{
    new_store, AuditClient, AuditError, EntryFields, NativeBackend, SegmentInfo, StreamId,
    StreamPolicy, Tier,
};
use wasmtime::Store;

/// Root CLI. `wasmosctl` grows subcommand sets over time; `audit` is
/// the first, backing the ADR-0020 control-plane surface.
#[derive(Debug, Parser)]
#[command(
    name = "wasmosctl",
    version,
    about = "wasmos operator control-plane CLI",
    long_about = "wasmos operator control-plane CLI. The `audit` subcommand set drives the \
                  wasmos:secure-log@0.1.0/control interface (ADR-0020). By default it opens the \
                  native secure-log store directly; passing `--provider <path.wasm>` switches to \
                  the composed wasm provider path (capability enforcement + tenant scoping)."
)]
struct Cli {
    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Operate on the wasmos audit control plane.
    Audit(AuditArgs),
}

#[derive(Debug, Args)]
struct AuditArgs {
    /// Path to a fully-composed `wasmos-secure-log-admin.wasm`
    /// component. Every `secure-log:log/*` import MUST already be
    /// satisfied inside the composed graph — the CLI does not wire
    /// host impls for the primitive substrate.
    ///
    /// When present, wasmosctl uses the wasm backend (composed
    /// provider path — capability enforcement, tenant scoping).
    /// When absent, wasmosctl uses the native backend (direct
    /// in-process access to the secure-log Rust API; NO capability
    /// enforcement — see `crates/wasmosctl/src/native_backend.rs` for
    /// the trust posture).
    ///
    /// Falls back to the `WASMOS_SECURE_LOG_ADMIN` env var when the
    /// flag is not passed.
    #[arg(long, global = true, env = "WASMOS_SECURE_LOG_ADMIN")]
    provider: Option<PathBuf>,

    /// Secure-log store locator. For the wasm backend, passed
    /// verbatim to `control.open(config)`. For the native backend,
    /// the SQLite path (or `":memory:"` for an in-memory store). See
    /// `docs/design/wasmos-audit-ops.md` §4.
    ///
    /// Required for the native backend; optional at the CLI level
    /// for the wasm backend because a future provider might carry an
    /// implicit backend.
    #[arg(long, global = true, env = "WASMOS_SECURE_LOG_CONFIG")]
    store_config: Option<String>,

    #[command(subcommand)]
    command: AuditCommand,
}

#[derive(Debug, Subcommand)]
enum AuditCommand {
    /// Enumerate streams. Passing `--tenant` restricts to one
    /// tenant; omitting it returns every stream the grant covers.
    ListStreams {
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Print the highest seqno in a stream, or `<empty>` if none.
    Head(StreamRef),
    /// Print the last N entries of a stream, oldest first.
    Tail {
        #[command(flatten)]
        stream: StreamRef,
        /// Number of trailing entries to fetch. Capped at
        /// stream-head; requests larger than the stream head are
        /// silently clamped.
        #[arg(long, default_value_t = 10)]
        count: u64,
    },
    /// Read one entry by seqno and pretty-print its fields.
    Read {
        #[command(flatten)]
        stream: StreamRef,
        #[arg(long)]
        seqno: u64,
    },
    /// Walk the hash chain between two seqnos (inclusive) and verify
    /// every link. Exits non-zero on integrity violation.
    Verify {
        #[command(flatten)]
        stream: StreamRef,
        #[arg(long)]
        from: u64,
        #[arg(long)]
        to: u64,
    },
    /// Force closure of the currently-open segment for a stream,
    /// Merkle-sealing everything appended since the last close.
    CloseSegment(StreamRef),
    /// List every sealed segment for a stream, oldest first.
    ListSegments(StreamRef),
    /// Register a new stream under a tenant.
    CreateStream {
        /// Stream name (the tenant-scoped identifier the provider
        /// rewrites into a `secure-log:log` stream-id).
        name: String,
        #[arg(long)]
        tenant: String,
        /// Confidentiality tier — drives Phase 5 AEAD derivation.
        #[arg(long, value_enum)]
        tier: TierArg,
        /// Optional human description recorded in the stream policy.
        #[arg(long)]
        description: Option<String>,
    },
    /// Soft-delete a stream. Existing entries remain readable +
    /// verifiable; new appends are rejected upstream by the
    /// wasmos-audit provider.
    DeprecateStream(StreamRef),
    /// Verify one segment's stored signature against its recomputed
    /// checkpoint hash. Prints the hash on success.
    ///
    /// Not supported by the native backend — signing requires a
    /// CheckpointSigner identity resolver that only the composed
    /// wasm provider path wires. Run with `--provider <path.wasm>`.
    VerifySegmentSignature {
        #[arg(long)]
        segment_id: u64,
    },
    /// Verify a stream's whole signed-checkpoint chain from genesis
    /// to head. Prints the count of signed segments walked.
    ///
    /// Not supported by the native backend — same rationale as
    /// `verify-segment-signature`.
    VerifyCheckpointChain(StreamRef),
}

/// Shared argument group: every stream-scoped subcommand takes a
/// tenant + name pair, projecting into the WIT `stream-id` record.
#[derive(Debug, Args)]
struct StreamRef {
    /// Tenant identifier — must match the `[audit].tenant` config
    /// on the runtime that produced the stream (see
    /// `docs/design/wasmos-audit-ops.md` §1).
    #[arg(long)]
    tenant: String,
    /// Stream name; typically the emitting subsystem
    /// (e.g. `audit:wasmos.chronos`, `audit:wasmos.capabilities`).
    #[arg(long)]
    stream: String,
}

impl StreamRef {
    fn to_wit(&self) -> StreamId {
        StreamId {
            tenant: self.tenant.clone(),
            name: self.stream.clone(),
        }
    }
}

/// Clap-facing mirror of the WIT `tier` enum. The `ValueEnum` derive
/// gives us kebab-case parsing (`--tier=highly-restricted`) matching
/// the WIT vocabulary.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum TierArg {
    Public,
    Protected,
    HighlyRestricted,
}

impl From<TierArg> for Tier {
    fn from(t: TierArg) -> Self {
        match t {
            TierArg::Public => Tier::Public,
            TierArg::Protected => Tier::Protected,
            TierArg::HighlyRestricted => Tier::HighlyRestricted,
        }
    }
}

// -----------------------------------------------------------------
// Backend dispatch.
//
// Two backends land in the same CLI subcommand set:
//
// - `Backend::Wasm` — loads a composed provider `.wasm` and drives
//   its wasmos:secure-log/control exports via wasmtime. Async under
//   the hood (bindgen returns `call_*` async wrappers).
// - `Backend::Native` — direct in-process access to the secure-log
//   Rust API. Sync under the hood.
//
// The `Backend` enum hides the shape difference so the subcommand
// match in `run(...)` doesn't repeat itself. Every method is `async`
// so both arms compose cleanly with the tokio runtime; the native
// arm's body is a sync call inside the async fn, which is what a
// CLI wants (short-lived, no benefit to spawn_blocking).

enum Backend {
    Native(NativeBackend),
    Wasm {
        client: AuditClient,
        store: Store<()>,
    },
}

impl Backend {
    async fn list_streams(&mut self, tenant: Option<&str>) -> Result<Vec<StreamId>, AuditError> {
        match self {
            Backend::Native(b) => b.list_streams(tenant),
            Backend::Wasm { client, store } => client.list_streams(store, tenant).await,
        }
    }

    async fn stream_head(&mut self, id: &StreamId) -> Result<Option<u64>, AuditError> {
        match self {
            Backend::Native(b) => b.stream_head(id),
            Backend::Wasm { client, store } => client.stream_head(store, id).await,
        }
    }

    async fn read_range(
        &mut self,
        id: &StreamId,
        from: u64,
        to: u64,
    ) -> Result<Vec<EntryFields>, AuditError> {
        match self {
            Backend::Native(b) => b.read_range(id, from, to),
            Backend::Wasm { client, store } => client.read_range(store, id, from, to).await,
        }
    }

    async fn read_entry(&mut self, seqno: u64) -> Result<EntryFields, AuditError> {
        match self {
            Backend::Native(b) => b.read_entry(seqno),
            Backend::Wasm { client, store } => client.read_entry(store, seqno).await,
        }
    }

    async fn verify_chain(
        &mut self,
        id: &StreamId,
        from: u64,
        to: u64,
    ) -> Result<(), AuditError> {
        match self {
            Backend::Native(b) => b.verify_chain(id, from, to),
            Backend::Wasm { client, store } => client.verify_chain(store, id, from, to).await,
        }
    }

    async fn close_segment(&mut self, id: &StreamId) -> Result<SegmentInfo, AuditError> {
        match self {
            Backend::Native(b) => b.close_segment(id),
            Backend::Wasm { client, store } => client.close_segment(store, id).await,
        }
    }

    async fn list_segments(&mut self, id: &StreamId) -> Result<Vec<SegmentInfo>, AuditError> {
        match self {
            Backend::Native(b) => b.list_segments(id),
            Backend::Wasm { client, store } => client.list_segments(store, id).await,
        }
    }

    async fn create_stream(&mut self, policy: &StreamPolicy) -> Result<(), AuditError> {
        match self {
            Backend::Native(b) => b.create_stream(policy),
            Backend::Wasm { client, store } => client.create_stream(store, policy).await,
        }
    }

    async fn deprecate_stream(&mut self, id: &StreamId) -> Result<(), AuditError> {
        match self {
            Backend::Native(b) => b.deprecate_stream(id),
            Backend::Wasm { client, store } => client.deprecate_stream(store, id).await,
        }
    }

    async fn verify_segment_signature(&mut self, segment_id: u64) -> Result<Vec<u8>, AuditError> {
        match self {
            Backend::Native(b) => b.verify_segment_signature(segment_id),
            Backend::Wasm { client, store } => {
                client.verify_segment_signature(store, segment_id).await
            }
        }
    }

    async fn verify_checkpoint_chain(&mut self, id: &StreamId) -> Result<u32, AuditError> {
        match self {
            Backend::Native(b) => b.verify_checkpoint_chain(id),
            Backend::Wasm { client, store } => client.verify_checkpoint_chain(store, id).await,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wasmosctl: {e:#}");
            // ADR-0016 §Load-bearing invariants #4 — integrity
            // violations MUST NOT be swallowed. Surface them with a
            // distinct exit code so batch scripts can branch on
            // "chain broke" vs "operator error".
            if let Some(AuditError::IntegrityViolation(_)) = e.downcast_ref::<AuditError>() {
                return ExitCode::from(3);
            }
            if let Some(AuditError::ProviderMissing { .. }) = e.downcast_ref::<AuditError>() {
                eprintln!(
                    "\nnote: `--provider <path.wasm>` was set but the wasm component \
                     could not be loaded. Either fix the path, unset --provider (or \
                     WASMOS_SECURE_LOG_ADMIN) to fall back to the native backend, or \
                     see ADR-0020 §Consequences for how the composed provider is \
                     built."
                );
                return ExitCode::from(2);
            }
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let TopCommand::Audit(args) = cli.command;

    // ----- Backend selection (implicit) -----
    //
    // --provider present → wasm backend; absent → native backend.
    // Matches the "just works" ergonomic expectation for a CLI: an
    // operator with just a sqlite audit file gets a working
    // `wasmosctl audit ...` today; an operator with a composed
    // provider `.wasm` gets the tenant-scoping / grant-enforcement
    // path by opting in.
    let mut backend = if let Some(provider) = args.provider.clone() {
        let client = AuditClient::from_provider_path(&provider)?;
        let mut store = new_store(&client);
        // Every backend-touching subcommand needs `open(config)` first.
        // The CLI keeps this implicit rather than making the operator
        // remember it — the WIT contract enshrines the "MUST be called
        // once before any other operation" invariant, and there's no
        // reason to expose that ordering here.
        if let Some(cfg) = args.store_config.as_deref() {
            client.open(&mut store, cfg).await?;
        } else {
            eprintln!(
                "wasmosctl: warning: no --store-config / \
                 WASMOS_SECURE_LOG_CONFIG set; the loaded provider must \
                 already have an implicit backend (unusual)."
            );
        }
        Backend::Wasm { client, store }
    } else {
        // Native backend REQUIRES --store-config; without it there is
        // no backing store to open.
        let cfg = args
            .store_config
            .as_deref()
            .context(
                "--store-config <path> (or WASMOS_SECURE_LOG_CONFIG) required for the \
                 native backend; pass --provider <path.wasm> to use the composed wasm \
                 backend instead",
            )?;
        // Loud one-liner so an operator running a rescue op knows
        // they are NOT in the grant-enforcing path. See
        // `crates/wasmosctl/src/native_backend.rs` module docs for
        // the trust posture.
        eprintln!(
            "wasmosctl: native backend (no --provider) — direct sqlite access, \
             capability grants NOT enforced"
        );
        Backend::Native(NativeBackend::open(cfg)?)
    };

    match args.command {
        AuditCommand::ListStreams { tenant } => {
            let streams = backend.list_streams(tenant.as_deref()).await?;
            if streams.is_empty() {
                println!("<no streams>");
            } else {
                for id in streams {
                    println!("{}\t{}", id.tenant, id.name);
                }
            }
        }
        AuditCommand::Head(sref) => {
            let id = sref.to_wit();
            match backend.stream_head(&id).await? {
                Some(h) => println!("{h}"),
                None => println!("<empty>"),
            }
        }
        AuditCommand::Tail { stream, count } => {
            let id = stream.to_wit();
            let head = backend.stream_head(&id).await?;
            let Some(head) = head else {
                println!("<empty>");
                return Ok(());
            };
            let from = head.saturating_sub(count.saturating_sub(1));
            let entries = backend.read_range(&id, from, head).await?;
            for e in entries {
                print_entry(&e);
            }
        }
        AuditCommand::Read { stream: _, seqno } => {
            // `read-entry` is globally-scoped on seqno in the WIT
            // contract; the stream ref is accepted for symmetry
            // with the other subcommands but not passed through.
            let entry = backend.read_entry(seqno).await?;
            print_entry(&entry);
        }
        AuditCommand::Verify { stream, from, to } => {
            let id = stream.to_wit();
            backend.verify_chain(&id, from, to).await?;
            println!("chain verified: {}..={} on {}:{}", from, to, id.tenant, id.name);
        }
        AuditCommand::CloseSegment(sref) => {
            let id = sref.to_wit();
            let info = backend.close_segment(&id).await?;
            print_segment(&info);
        }
        AuditCommand::ListSegments(sref) => {
            let id = sref.to_wit();
            let segs = backend.list_segments(&id).await?;
            if segs.is_empty() {
                println!("<no segments>");
            } else {
                for s in segs {
                    print_segment(&s);
                }
            }
        }
        AuditCommand::CreateStream {
            name,
            tenant,
            tier,
            description,
        } => {
            let policy = StreamPolicy {
                stream: StreamId {
                    tenant: tenant.clone(),
                    name: name.clone(),
                },
                tier: tier.into(),
                description,
            };
            backend.create_stream(&policy).await?;
            println!("created stream {tenant}:{name}");
        }
        AuditCommand::DeprecateStream(sref) => {
            let id = sref.to_wit();
            backend.deprecate_stream(&id).await?;
            println!("deprecated stream {}:{}", id.tenant, id.name);
        }
        AuditCommand::VerifySegmentSignature { segment_id } => {
            let hash = backend.verify_segment_signature(segment_id).await?;
            println!("segment {segment_id} checkpoint-hash: {}", hex(&hash));
        }
        AuditCommand::VerifyCheckpointChain(sref) => {
            let id = sref.to_wit();
            let n = backend.verify_checkpoint_chain(&id).await?;
            println!("verified {n} signed segments on {}:{}", id.tenant, id.name);
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------
// Formatting helpers. The WIT records carry byte-lists (hashes) that
// only make sense as hex; the timestamp is already RFC3339. Keep the
// output pipe-friendly (one record per line, tab-separated fields)
// rather than JSON — an operator eyeballing a `head` result should be
// able to grep it, and a future `--format=json` flag is a compatible
// addition.

fn print_entry(e: &EntryFields) {
    println!("seqno={}", e.seqno);
    println!("  stream-id       = {}", e.stream_id);
    println!("  session-id      = {}", e.session_id);
    println!("  boot-id         = {}", e.boot_id);
    println!("  timestamp       = {}", e.timestamp_rfc3339);
    println!("  event-type      = {}", e.event_type);
    println!("  severity        = {:?}", e.severity);
    println!("  producer        = {}", e.producer);
    println!("  payload-encoding= {}", e.payload_encoding);
    println!("  payload         = {} bytes", e.payload.len());
    println!("  prev-entry-hash = {}", hex(&e.prev_entry_hash));
}

fn print_segment(s: &SegmentInfo) {
    println!("segment-id={}", s.segment_id);
    println!("  stream-id           = {}", s.stream_id);
    println!("  seq-start..seq-end  = {}..={}", s.seq_start, s.seq_end);
    println!("  merkle-root         = {}", hex(&s.merkle_root));
    println!("  last-entry-hash     = {}", hex(&s.last_entry_hash));
    println!("  prev-checkpoint-hash= {}", hex(&s.prev_checkpoint_hash));
    println!("  closed-at           = {}", s.closed_at_rfc3339);
    println!(
        "  signature           = {}",
        s.signature.as_ref().map(|b| hex(b)).unwrap_or_else(|| "<unsigned>".into())
    );
    println!(
        "  signer-identity     = {}",
        s.signer_identity.as_deref().unwrap_or("<unsigned>")
    );
}

fn hex(b: &[u8]) -> String {
    // 32-byte hashes come out to 64 chars — no dependency on the
    // `hex` crate needed for this handful of call sites.
    let mut out = String::with_capacity(b.len() * 2);
    for byte in b {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
