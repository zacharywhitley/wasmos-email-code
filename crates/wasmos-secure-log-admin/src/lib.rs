//! wasmos-secure-log-admin — the wasm-component provider satisfying
//! `wasmos:secure-log@0.1.0/admin-provider` (ADR-0020) with the
//! ADR-0021 policy layer wired in.
//!
//! # Policy layer landing (per ADR-0021)
//!
//! ADR-0020 §Rollout shipped this crate as a shape-baseline pass-through
//! and named the policy layer as the ADR-0021 follow-up. This landing
//! IS that follow-up. Every control-op now prefaces its substrate call
//! with a `require(cap, constraints)?` gate that dispatches to
//! `wasmos:host/capability-authority.check(...)` (ADR-0021). On
//! `Decision::Deny(reason)`, the op short-circuits with
//! `ControlError::NotAuthorized(reason)`; on `Decision::Permit(_)`,
//! the op proceeds to the substrate exactly as it did in the
//! shape-baseline landing.
//!
//! The composed-wasm path (`wasmosctl audit --provider composed.wasm`)
//! is now MEANINGFULLY different from `wasmosctl`'s native backend:
//!
//! - **Native backend** (`crates/wasmosctl/src/native_backend.rs`) —
//!   rescue-tool posture. Documented as such. **Bypasses policy.**
//! - **Composed backend** (this crate + a `secure-log:log/*` substrate
//!   + a runtime that satisfies the `wasmos:host/*` imports) —
//!   **enforces policy.** Every op runs through the ADR-0011
//!   `CapabilityAuthority::check` path against the ambient principal
//!   from `wasmos:host/invocation-context` (ADR-0018).
//!
//! Same subcommand surface, same LogError→ControlError bridge, same
//! diagnostic strings — but the composed path now produces
//! `ControlError::NotAuthorized` for grants that don't cover the
//! requested op, and the native backend never does.
//!
//! ## Capability convention
//!
//! Reads gate on `wasmos:secure-log/read`; mutations gate on
//! `wasmos:secure-log/admin`. See `capabilities` constants below.
//! The `open` lifecycle op is a mutation (opens a store) so it
//! carries the admin cap; every other op maps by intent (evidentiary
//! read + integrity verification are reads; stream administration +
//! segment closure + signing are admin).
//!
//! ## Tenant-constraint convention (ADR-0011 §Tenant-constraint convention)
//!
//! Ops that name a tenant-scoped resource (via `stream-id { tenant,
//! name }`) pass the tenant through as
//! `constraint { key: "tenant", value: json(tenant) }`. A grant
//! carrying a matching tenant constraint covers the op; a grant with
//! a different tenant (or no `tenant` binding when the request supplies
//! one) fails the check. Ops that name no stream (`open`,
//! `read-entry(seqno)`, `read-segment(segment-id)`, proof helpers,
//! signing helpers) pass an empty constraint list — the grant scoping
//! for those falls on the capability id alone.
//!
//! # Shape-baseline retained
//!
//! The pass-through machinery (stream-id join, tier mapping,
//! `LogError` → `ControlError` bridge) is unchanged from the ADR-0020
//! landing. See the git history + the crate's README for that
//! shape's rationale; this doc focuses on what the policy layer adds
//! on top.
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
//! `control-error::not-authorized` is populated ONLY by the ADR-0021
//! `require(...)` gate — never by the substrate.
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
    // world and adds the ADR-0018 + ADR-0021 wasmos-host imports.
    // `generate_all` pulls every referenced interface (the
    // `wasmos:secure-log/{types,control}` exports; the substrate
    // `secure-log:log/{log,encoder,checkpoint}` imports; the
    // `wasmos:host/{invocation-context,capability-authority}` imports)
    // without a manual `additional_derives` list.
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
    //   - `decision`, `constraint` (ADR-0021) surface under
    //     `wasmos::host::capability_authority::*` on the import side.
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

    // ADR-0021 host import — the runtime satisfies this with the
    // `caps::host_capability_authority` linker registration that
    // dispatches to `CapabilityAuthority::check` under the ambient
    // principal from `wasmos:host/invocation-context` (ADR-0018).
    use wasmos::host::capability_authority as host_ca;
    use wasmos::host::capability_authority::{Constraint, Decision};

    // -----------------------------------------------------------------
    // Capability constants — ADR-0012 grammar.
    //
    // Two capabilities cover the entire control surface:
    //
    //   - CAP_READ — evidentiary read + integrity verification. Grants
    //     with this cap can enumerate and verify sealed rows but
    //     cannot create / deprecate streams or force segment closure.
    //   - CAP_ADMIN — stream administration + segment closure +
    //     signing. Includes `open` (a store lifecycle op).
    //
    // No sub-capabilities today; a v0.2 split (e.g. `sign` distinct
    // from `admin`) is possible without changing this WIT surface
    // (the guest picks a different constant per op).
    // -----------------------------------------------------------------

    /// Capability required for evidentiary read + integrity
    /// verification operations. ADR-0012 grammar
    /// `<namespace>:<subsystem>/<action>`.
    const CAP_READ: &str = "wasmos:secure-log/read";
    /// Capability required for stream administration + segment
    /// closure + signing operations. ADR-0012 grammar.
    const CAP_ADMIN: &str = "wasmos:secure-log/admin";

    struct Component;

    impl ControlGuest for Component {
        // -- Lifecycle ------------------------------------------------

        fn open(config: String) -> Result<(), ControlError> {
            // `open` is an admin-class op (opens the backing store);
            // no tenant is bound to the call itself, so no tenant
            // constraint. Callers that want tenant-scoped `open`
            // ability run under a grant on `wasmos:secure-log/admin`
            // with no tenant binding, or with a tenant binding that
            // covers "all tenants they administer" — the check would
            // permit either.
            require(CAP_ADMIN, Vec::new())?;
            sl_log::open(&config).map_err(lift_log_error)
        }

        // -- Stream administration -----------------------------------

        fn create_stream(policy: StreamPolicy) -> Result<(), ControlError> {
            require(CAP_ADMIN, tenant_constraints(&policy.stream.tenant))?;
            let stream = join_stream_key(&policy.stream);
            let tier = tier_as_str(policy.tier);
            let description = policy.description.as_deref();
            sl_log::create_stream(&stream, tier, description).map_err(lift_log_error)
        }

        fn list_streams(
            tenant: Option<String>,
        ) -> Result<Vec<StreamId>, ControlError> {
            // `list-streams` is a read; when a tenant filter is
            // supplied we pass it through as a constraint so a
            // caller with a single-tenant grant can only enumerate
            // its own tenant. `list-streams(none)` passes no tenant
            // constraint — a caller with a multi-tenant grant sees
            // the union (matching the WIT contract on
            // list-streams(none) as documented in the vendored
            // control.wit); a caller with a single-tenant grant
            // sees a deny (grant carries tenant binding; request
            // does not; the grant does not satisfy the "no
            // constraint" request unless the caller ALSO holds a
            // matching unscoped grant).
            let constraints = tenant
                .as_deref()
                .map(tenant_constraints)
                .unwrap_or_default();
            require(CAP_READ, constraints)?;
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
            require(CAP_ADMIN, tenant_constraints(&stream.tenant))?;
            let key = join_stream_key(&stream);
            sl_log::deprecate_stream(&key).map_err(lift_log_error)
        }

        // -- Evidentiary read ----------------------------------------

        fn read_entry(seqno: u64) -> Result<EntryFields, ControlError> {
            // `read-entry(seqno)` names no stream — the tenant of
            // the resulting entry is not known until after the read.
            // We gate on CAP_READ alone; a caller with a
            // tenant-scoped grant that walks entries across seqnos
            // gets denied on the first entry not covered by the
            // grant only if we ADDITIONALLY check the fetched
            // entry's stream against the grant's tenant. That
            // secondary check is a v0.2 shape decision (the
            // substrate's `read` does not tell us the stream up
            // front); today the primary gate is capability id and
            // the grant carrier retains the "seqno enumeration"
            // scoping responsibility.
            require(CAP_READ, Vec::new())?;
            sl_log::read(seqno).map_err(lift_log_error)
        }

        fn read_range(
            stream: StreamId,
            from_seqno: u64,
            to_seqno: u64,
        ) -> Result<Vec<EntryFields>, ControlError> {
            require(CAP_READ, tenant_constraints(&stream.tenant))?;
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
            require(CAP_READ, tenant_constraints(&stream.tenant))?;
            let key = join_stream_key(&stream);
            sl_log::head(&key).map_err(lift_log_error)
        }

        // -- Segments -------------------------------------------------

        fn close_segment(stream: StreamId) -> Result<SegmentInfo, ControlError> {
            require(CAP_ADMIN, tenant_constraints(&stream.tenant))?;
            let key = join_stream_key(&stream);
            sl_log::close_segment(&key).map_err(lift_log_error)
        }

        fn list_segments(
            stream: StreamId,
        ) -> Result<Vec<SegmentInfo>, ControlError> {
            require(CAP_READ, tenant_constraints(&stream.tenant))?;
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
            // Same "no tenant at request time" note as `read_entry`
            // — the segment's owning stream is not knowable without
            // fetching the segment first.
            require(CAP_READ, Vec::new())?;
            sl_log::read_segment(segment_id).map_err(lift_log_error)
        }

        // -- Integrity verification ----------------------------------

        fn verify_chain(
            stream: StreamId,
            from_seqno: u64,
            to_seqno: u64,
        ) -> Result<(), ControlError> {
            require(CAP_READ, tenant_constraints(&stream.tenant))?;
            let key = join_stream_key(&stream);
            sl_log::verify_chain(&key, from_seqno, to_seqno).map_err(lift_log_error)
        }

        fn build_inclusion_proof(seqno: u64) -> Result<InclusionProof, ControlError> {
            // Proof helpers are seqno-scoped, tenant-agnostic at
            // the request boundary (same note as `read_entry`).
            require(CAP_READ, Vec::new())?;
            sl_log::build_inclusion_proof(seqno).map_err(lift_log_error)
        }

        fn verify_inclusion_proof(
            proof: InclusionProof,
            expected_root: Vec<u8>,
        ) -> Result<(), ControlError> {
            // Pure verification helper — no store touch. Still gated
            // so a caller without ANY grant on secure-log cannot
            // borrow the provider as a free proof-verification
            // oracle.
            require(CAP_READ, Vec::new())?;
            sl_log::verify_inclusion_proof(&proof, &expected_root).map_err(lift_log_error)
        }

        // -- Checkpoint signing (Phase 3) ----------------------------

        fn sign_segment(
            identity: String,
            segment_id: u64,
        ) -> Result<(Vec<u8>, Vec<u8>), ControlError> {
            // Signing is an admin-class op — the key never crosses
            // the component boundary but a signature is materially
            // an authoritative statement about the segment.
            require(CAP_ADMIN, Vec::new())?;
            sl_checkpoint::sign_segment(&identity, segment_id).map_err(lift_log_error)
        }

        fn verify_segment_signature(segment_id: u64) -> Result<Vec<u8>, ControlError> {
            require(CAP_READ, Vec::new())?;
            sl_checkpoint::verify_segment_signature(segment_id).map_err(lift_log_error)
        }

        fn verify_checkpoint_chain(stream: StreamId) -> Result<u32, ControlError> {
            require(CAP_READ, tenant_constraints(&stream.tenant))?;
            let key = join_stream_key(&stream);
            sl_checkpoint::verify_checkpoint_chain(&key).map_err(lift_log_error)
        }
    }

    export!(Component);

    // ---------------------------------------------------------------
    // ADR-0021 gate — the require(...) helper every control-op runs
    // through before touching the substrate.
    //
    // Dispatches to `wasmos:host/capability-authority.check(cap,
    // constraints)`. The host resolves the ambient principal from
    // `wasmos:host/invocation-context.current()` (ADR-0018) and runs
    // the ADR-0011 `CapabilityAuthority::check` path. On Permit the
    // op proceeds; on Deny the op short-circuits with
    // `ControlError::NotAuthorized(reason)` — that arm was dead in
    // the shape-baseline landing and is populated exclusively by
    // this helper (never by the substrate).
    //
    // The `_grant_id` on the Permit arm is ignored today. When a
    // future landing wants to stamp the matched grant onto audit
    // records the provider emits, thread the id through here (the
    // pattern is documented at
    // `wasmos_capability_authority::Decision::grant_id`).
    // ---------------------------------------------------------------

    fn require(
        capability: &str,
        constraints: Vec<Constraint>,
    ) -> Result<(), ControlError> {
        match host_ca::check(capability, &constraints) {
            Decision::Permit(_grant_id) => Ok(()),
            Decision::Deny(reason) => Err(ControlError::NotAuthorized(reason)),
        }
    }

    /// Build the tenant-constraint list a control-op passes into
    /// `require(...)` when the op names a tenant-scoped resource.
    /// See the module rustdoc §"Tenant-constraint convention" and
    /// ADR-0011 §Tenant-constraint convention. Empty tenant renders
    /// as an empty constraint list — a caller reaching a
    /// tenant-scoped op with an empty tenant is a shape violation
    /// the substrate will surface separately, but we do not
    /// preemptively deny here (the check may still permit under a
    /// grant with no tenant binding).
    fn tenant_constraints(tenant: &str) -> Vec<Constraint> {
        if tenant.is_empty() {
            return Vec::new();
        }
        vec![Constraint {
            key: "tenant".to_string(),
            // JSON-encode the tenant string per the ADR-0021
            // constraint contract — the WIT wire form is a JSON
            // scalar (a JSON string here). Hand-format to avoid
            // pulling a JSON crate into the cdylib: strings get
            // wrapped in `"` and any embedded `"` / `\` escape.
            value: json_encode_string(tenant),
        }]
    }

    /// Hand-format a string as a JSON string literal (the shape the
    /// ADR-0021 `constraint.value` field carries for a tenant
    /// binding). Escapes the two characters JSON reserves inside a
    /// string; every other byte passes through unchanged. Tenant ids
    /// are ADR-0011-shaped identifiers so the escape branches never
    /// fire in practice — the belt is defensive.
    fn json_encode_string(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                other => out.push(other),
            }
        }
        out.push('"');
        out
    }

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
