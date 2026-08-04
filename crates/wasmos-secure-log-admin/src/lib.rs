//! wasmos-secure-log-admin — the wasm-component provider satisfying
//! `wasmos:secure-log@0.1.0/admin-provider` (ADR-0020).
//!
//! # Shape-baseline landing (per ADR-0020 §Rollout)
//!
//! This is the SHAPE BASELINE landing per ADR-0020 §Rollout. There is
//! NO policy layer today — every operation dispatches directly to the
//! imported `secure-log:log/{log, encoder, checkpoint}` substrate.
//! That means:
//!
//!   - `create-stream` / `list-streams` / `deprecate-stream` bypass
//!     tenant scoping — a caller with a grant for tenant A can create
//!     or read streams under tenant B by supplying the appropriate
//!     `stream-id { tenant, name }` record.
//!   - No `control-error::not-authorized` is ever produced by this
//!     provider today. That arm activates in a follow-up commit when
//!     the capability-authority WIT lands (proposed ADR-0021).
//!
//! Functionally equivalent to wasmosctl's native-backend today
//! (`crates/wasmosctl/src/native_backend.rs`), but via the
//! composed-wasm sandbox path. Value:
//!
//!   1. **Composition is a supply-chain boundary.** A downstream
//!      that reaches the substrate via this composed `.wasm` has one
//!      wasm-sandbox seam between the operator surface and the sqlite
//!      file the raw Rust API would touch directly. That seam is what
//!      the future policy layer lives at.
//!   2. **Integration tests can exercise the wac-plug path** — see
//!      `tests/e2e-wasmosctl-composed/` for the smoke that composes
//!      this provider with `secure-log-file` and drives it through
//!      `wasmosctl::AuditClient`.
//!   3. **The future policy layer has a fixed target to slot into.**
//!      Landing the shape today pins the seam; the follow-up commit
//!      grows the wrapper world's imports and inserts a gate at the
//!      front of each operation, and the composed graph otherwise
//!      stays byte-compatible.
//!
//! # `LogError` → `ControlError` mapping
//!
//! The 11-arm-to-4-arm shape is documented in ADR-0020 §Vendored
//! substrate. The reference implementation lives in
//! `crates/wasmosctl/src/native_backend.rs::lift_secure_log_error`.
//! [`component::lift_log_error`] materializes the same mapping at
//! the WIT boundary:
//!
//! - `entry-not-found`, `stream-not-found`, `segment-not-found`,
//!   `empty-segment` → `control-error::not-found(msg)`
//! - `chain-broken`, `inclusion-mismatch` →
//!   `control-error::integrity-violation(msg)` (MUST NOT be swallowed
//!   per ADR-0016 §Load-bearing invariants #4)
//! - `invalid` → `control-error::invalid(msg)`
//! - `storage`, `encoding`, `not-implemented`,
//!   `segment-already-closed` → `control-error::backend(msg)`
//!
//! `control-error::not-authorized` never fires today — see the trust
//! posture above.
//!
//! # `stream-id { tenant, name }` rewriting
//!
//! ADR-0020 §Load-bearing invariants #2: callers never construct raw
//! `secure-log:log` stream-ids. The provider owns the rewrite. This
//! landing uses the documented `{tenant}:{name}` shape (mirrors
//! `wasmosctl::NativeBackend::compose_stream_id`):
//!
//! ```text
//!     stream-id { tenant: "acme", name: "audit:chronos" }
//!       -> "acme:audit:chronos"
//! ```
//!
//! An empty tenant renders as the bare `name` (rescue-path parity
//! with the native backend).
//!
//! # Native vs. wasm builds
//!
//! The crate is a `cdylib` whose sole output is the wasm32 component.
//! On native (`cargo check --manifest-path
//! crates/wasmos-secure-log-admin/Cargo.toml`) the
//! `wit_bindgen::generate!` macro would expand against WIT signatures
//! whose ABI only makes sense on wasm-guest. Gating the whole
//! implementation surface under `#[cfg(target_family = "wasm")]`
//! produces a native cdylib that compiles cleanly and does nothing —
//! same shape as `crates/wasmos-audit-provider/src/lib.rs` and
//! `tests/e2e-wasm32/guest/src/lib.rs`.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

// Native no-op — see the module-level rustdoc.
#[cfg(not(target_family = "wasm"))]
mod component {}

// Wasm-only glue — wit-bindgen expansion + the guest impl.
#[cfg(target_family = "wasm")]
mod component {
    // The `admin-provider-impl` wrapper world (see `wit/world.wit`)
    // `include`s the upstream `wasmos:secure-log/admin-provider@0.1.0`
    // world verbatim. `generate_all` pulls every referenced
    // interface (`wasmos:secure-log/{types,control}` exports;
    // `secure-log:log/{log,encoder,checkpoint}` imports) without a
    // manual `additional_derives` list.
    wit_bindgen::generate!({
        path: "wit",
        world: "admin-provider-impl",
        generate_all,
    });

    // -----------------------------------------------------------------
    // Type surface
    //
    // wit-bindgen places types at their SOURCE interface:
    //   - `tier`, `stream-id`, `stream-policy`, `control-error` are
    //     declared in `wasmos:secure-log/types` (exported), so they
    //     surface under `exports::wasmos::secure_log::types::*`.
    //   - `severity`, `entry-fields` are declared in
    //     `secure-log:log/encoder` (imported), so they surface under
    //     `secure_log::log::encoder::*`. The `use ... .{severity,
    //     entry-fields}` in the control interface reuses those exact
    //     types on the export side — no conversion needed.
    //   - `segment-info`, `inclusion-proof`, `proof-step` are declared
    //     in `secure-log:log/log` (imported), so they surface under
    //     `secure_log::log::log::*`. Same reuse story via the
    //     control interface's `use`.
    //   - `log-error` (the substrate error variant) surfaces under
    //     `secure_log::log::types::LogError` — the bridge below
    //     materializes the ADR-0020 11-arm → 4-arm mapping.
    // -----------------------------------------------------------------

    use exports::wasmos::secure_log::control::Guest as ControlGuest;
    use exports::wasmos::secure_log::types::{
        ControlError, StreamId, StreamPolicy, Tier,
    };

    // Substrate — imported by the wrapper world; the composed `.wasm`
    // satisfies these via `wac plug` against a real secure-log runtime
    // component (typically `secure-log-file` for tests, `secure-log-
    // sqlite` for production).
    use secure_log::log::log as sl_log;
    use secure_log::log::checkpoint as sl_checkpoint;
    use secure_log::log::types::{
        ChainBrokenDetail, InclusionMismatchDetail, LogError,
    };

    // Types shared via `use` between the substrate imports and the
    // control export — pulled from their imported-side home so both
    // sides see one Rust type.
    use secure_log::log::encoder::EntryFields;
    use secure_log::log::log::{InclusionProof, SegmentInfo};

    struct Component;

    impl ControlGuest for Component {
        // -- Lifecycle ------------------------------------------------

        fn open(config: String) -> Result<(), ControlError> {
            sl_log::open(&config).map_err(lift_log_error)
        }

        // -- Stream administration -----------------------------------

        fn create_stream(policy: StreamPolicy) -> Result<(), ControlError> {
            let stream = join_stream_key(&policy.stream);
            let tier = tier_as_str(policy.tier);
            let description = policy.description.as_deref();
            sl_log::create_stream(&stream, tier, description).map_err(lift_log_error)
        }

        fn list_streams(
            tenant: Option<String>,
        ) -> Result<Vec<StreamId>, ControlError> {
            let rows = sl_log::list_streams().map_err(lift_log_error)?;
            let want = tenant.as_deref();
            let mut out = Vec::with_capacity(rows.len());
            for r in rows {
                let Some((t, n)) = split_stream_key(&r.name) else {
                    // Skip pre-existing streams whose name has no
                    // ":" — they were not created by this provider
                    // (or by wasmosctl's native backend), so we cannot
                    // safely infer a tenant. Matches the pre-6c63801
                    // wasmos-secure-log-admin behavior of skipping the
                    // pre-seeded `default` stream.
                    continue;
                };
                if let Some(w) = want {
                    if t != w {
                        continue;
                    }
                }
                out.push(StreamId {
                    tenant: t.to_string(),
                    name: n.to_string(),
                });
            }
            Ok(out)
        }

        fn deprecate_stream(stream: StreamId) -> Result<(), ControlError> {
            let key = join_stream_key(&stream);
            sl_log::deprecate_stream(&key).map_err(lift_log_error)
        }

        // -- Evidentiary read ----------------------------------------

        fn read_entry(seqno: u64) -> Result<EntryFields, ControlError> {
            sl_log::read(seqno).map_err(lift_log_error)
        }

        fn read_range(
            stream: StreamId,
            from_seqno: u64,
            to_seqno: u64,
        ) -> Result<Vec<EntryFields>, ControlError> {
            if from_seqno > to_seqno {
                return Err(ControlError::Invalid(format!(
                    "read-range: from ({from_seqno}) > to ({to_seqno})"
                )));
            }
            // Same walking strategy as the native backend
            // (`crates/wasmosctl/src/native_backend.rs::read_range`):
            // the WIT `log.read` is globally-scoped on seqno, filter
            // to the requested stream, short-circuit on
            // `entry-not-found` so a range past head terminates
            // instead of erroring.
            let key = join_stream_key(&stream);
            let mut out = Vec::new();
            for seqno in from_seqno..=to_seqno {
                match sl_log::read(seqno) {
                    Ok(e) if e.stream_id == key => out.push(e),
                    Ok(_) => {}
                    Err(LogError::EntryNotFound(_)) => break,
                    Err(e) => return Err(lift_log_error(e)),
                }
            }
            Ok(out)
        }

        fn stream_head(stream: StreamId) -> Result<Option<u64>, ControlError> {
            let key = join_stream_key(&stream);
            sl_log::head(&key).map_err(lift_log_error)
        }

        // -- Segments -------------------------------------------------

        fn close_segment(stream: StreamId) -> Result<SegmentInfo, ControlError> {
            let key = join_stream_key(&stream);
            sl_log::close_segment(&key).map_err(lift_log_error)
        }

        fn list_segments(
            stream: StreamId,
        ) -> Result<Vec<SegmentInfo>, ControlError> {
            let key = join_stream_key(&stream);
            // `secure-log:log/log.list-segments` returns
            // `list<segment-info>` unconditionally — no
            // `result<...>` wrapping. Substrate signaling: an
            // unknown stream yields an empty list, not an error.
            // Match the substrate shape one-to-one; the ADR-0020
            // contract does not promise a distinct `not-found` here.
            Ok(sl_log::list_segments(&key))
        }

        fn read_segment(segment_id: u64) -> Result<SegmentInfo, ControlError> {
            sl_log::read_segment(segment_id).map_err(lift_log_error)
        }

        // -- Integrity verification ----------------------------------

        fn verify_chain(
            stream: StreamId,
            from_seqno: u64,
            to_seqno: u64,
        ) -> Result<(), ControlError> {
            let key = join_stream_key(&stream);
            sl_log::verify_chain(&key, from_seqno, to_seqno).map_err(lift_log_error)
        }

        fn build_inclusion_proof(seqno: u64) -> Result<InclusionProof, ControlError> {
            sl_log::build_inclusion_proof(seqno).map_err(lift_log_error)
        }

        fn verify_inclusion_proof(
            proof: InclusionProof,
            expected_root: Vec<u8>,
        ) -> Result<(), ControlError> {
            sl_log::verify_inclusion_proof(&proof, &expected_root).map_err(lift_log_error)
        }

        // -- Checkpoint signing (Phase 3) ----------------------------

        fn sign_segment(
            identity: String,
            segment_id: u64,
        ) -> Result<(Vec<u8>, Vec<u8>), ControlError> {
            sl_checkpoint::sign_segment(&identity, segment_id).map_err(lift_log_error)
        }

        fn verify_segment_signature(segment_id: u64) -> Result<Vec<u8>, ControlError> {
            sl_checkpoint::verify_segment_signature(segment_id).map_err(lift_log_error)
        }

        fn verify_checkpoint_chain(stream: StreamId) -> Result<u32, ControlError> {
            let key = join_stream_key(&stream);
            sl_checkpoint::verify_checkpoint_chain(&key).map_err(lift_log_error)
        }
    }

    export!(Component);

    // ---------------------------------------------------------------
    // StreamId ↔ raw stream-id string.
    //
    // ADR-0020 §Load-bearing invariants #2. The composed provider
    // OWNS the rewriting scheme. We use `{tenant}:{name}` for
    // parity with `wasmosctl::NativeBackend::compose_stream_id`
    // (docs/design/wasmos-audit-ops.md §6b) so an operator dropping
    // this composed provider in place of the native backend sees the
    // same stream_id row values in the sqlite store.
    // ---------------------------------------------------------------

    /// Compose a `stream-id { tenant, name }` record into the underlying
    /// substrate's `secure-log:log` stream-id string. Empty tenant
    /// renders as the bare `name` (rescue-path parity with the native
    /// backend).
    fn join_stream_key(stream: &StreamId) -> String {
        if stream.tenant.is_empty() {
            stream.name.clone()
        } else {
            format!("{}:{}", stream.tenant, stream.name)
        }
    }

    /// Split a substrate stream-id key back into `(tenant, name)`.
    /// Returns `None` when the key carries no `":"` — those streams
    /// are surfaced from `list-streams` by skipping (see the
    /// `list_streams` impl above for the rationale).
    fn split_stream_key(key: &str) -> Option<(&str, &str)> {
        key.split_once(':')
    }

    /// Mirror `wasmosctl::NativeBackend::wit_tier_as_str`. Matches
    /// `secure-log-sqlite`'s `secure_log_streams.tier` values +
    /// `secure_log::crypto::ConfidentialityTier::from_str`.
    fn tier_as_str(t: Tier) -> &'static str {
        match t {
            Tier::Public => "public",
            Tier::Protected => "protected",
            Tier::HighlyRestricted => "highly-restricted",
        }
    }

    // ---------------------------------------------------------------
    // `LogError` → `ControlError` — the 11-arm → 4-arm bridge from
    // ADR-0020 §Vendored substrate. Byte-for-byte parity with
    // `wasmosctl::NativeBackend::lift_secure_log_error` message
    // formatting so operator-visible diagnostics are identical
    // whether the CLI drives the native backend or the composed
    // wasm provider.
    // ---------------------------------------------------------------

    pub(crate) fn lift_log_error(e: LogError) -> ControlError {
        match e {
            // -- not-found bucket
            LogError::EntryNotFound(seqno) => {
                ControlError::NotFound(format!("entry not found: seqno={seqno}"))
            }
            LogError::SegmentNotFound(id) => {
                ControlError::NotFound(format!("segment not found: {id}"))
            }
            LogError::StreamNotFound(name) => {
                ControlError::NotFound(format!("stream not found: {name}"))
            }
            LogError::EmptySegment(stream) => ControlError::NotFound(format!(
                "no entries since last segment close for '{stream}'"
            )),
            // -- integrity-violation bucket — MUST NOT be swallowed
            LogError::ChainBroken(ChainBrokenDetail { seqno, reason }) => {
                ControlError::IntegrityViolation(format!(
                    "chain broken at seqno {seqno}: {reason}"
                ))
            }
            LogError::InclusionMismatch(InclusionMismatchDetail { seqno, segment_id }) => {
                ControlError::IntegrityViolation(format!(
                    "inclusion proof mismatch for seqno={seqno} in segment {segment_id}"
                ))
            }
            // -- invalid bucket
            LogError::Invalid(msg) => ControlError::Invalid(msg),
            // -- backend bucket
            LogError::Storage(msg) => ControlError::Backend(format!("storage: {msg}")),
            LogError::Encoding(msg) => ControlError::Backend(format!("encoding: {msg}")),
            LogError::NotImplemented => {
                ControlError::Backend("operation not implemented until a later phase".into())
            }
            LogError::SegmentAlreadyClosed(id) => {
                ControlError::Backend(format!("segment {id} already closed"))
            }
        }
    }
}
