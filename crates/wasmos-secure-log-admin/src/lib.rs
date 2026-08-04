//! wasmos-secure-log-admin — satisfies the
//! `wasmos:secure-log@0.1.0/admin-provider` WIT world (ADR-0020).
//!
//! The provider is the wasmos-native layer over the raw
//! `secure-log:log` substrate. Callers (`wasmosctl audit ...`,
//! runtime housekeeping loops, dedicated audit-review components)
//! bind against `wasmos:secure-log/control` and never see the
//! substrate directly. On the wire this crate:
//!
//! 1. **Rewrites `stream-id`.** Every WIT call takes a
//!    `stream-id { tenant, name }` record; the provider joins them
//!    as `"<tenant>:<name>"` for the underlying secure-log call. The
//!    scheme matches `docs/design/wasmos-audit-ops.md` §1's stream
//!    layout (`{tenant}:audit:{component-id}`) — the wasmos-audit
//!    provider writes at that shape, so admin reads compose 1-to-1.
//! 2. **Maps `tier` enum → vocabulary.** Where a call needs to
//!    stamp a tier into the underlying store (currently only
//!    `create-stream`), the enum discriminant maps to the frozen
//!    vocabulary `"public"` / `"protected"` / `"highly-restricted"`.
//!    Any WIT-level `Tier::HighlyRestricted` mistype fails at
//!    wit-bindgen decode; downstream `unknown tier` errors from
//!    secure-log therefore cannot happen through this provider.
//! 3. **Classifies bare-string errors → `control-error`.** The
//!    substrate returns `Result<T, String>`; the provider inspects
//!    the message and buckets it into one of the five WIT variants
//!    per the shape ADR-0020 §Load-bearing invariants #3 pins.
//!    Substring matching is brittle — [`classifier`] carries the
//!    `TODO(structured-secure-log-errors)` for when a future
//!    secure-log ships proper error kinds.
//! 4. **Enforces `open()`-first ordering.** ADR-0020 §Load-bearing
//!    invariants #6: `open` is a required first call. The provider
//!    tracks the flag in a wasm-local `AtomicBool` and refuses
//!    subsequent operations with `invalid("store not opened")` if
//!    `open` has never been called. The CLI dispatches `open`
//!    implicitly from `--store-config` so operators never construct
//!    the ordering by hand.
//! 5. **Deliberately does NOT expose `append`.** Per ADR-0020
//!    §Load-bearing invariants #1 the control plane omits any
//!    write-content path; audit content enters only through
//!    `wasmos:audit`. This crate carries no code that would
//!    fabricate one.
//!
//! Two of the WIT operations — `create-stream`, `list-streams`,
//! `deprecate-stream` — have no matching primitive in the vendored
//! `secure-log:log@0.1.0` interface today (streams come into
//! existence lazily on first `append`, and the interface exposes
//! no `list_streams` / `deprecate_stream` primitives at all). These
//! return `invalid("stream lifecycle not exposed via log interface
//! at v0.1")` with a `TODO(stream-lifecycle)` pointer. Every other
//! operation is a full pass-through.
//!
//! # Native vs. wasm builds
//!
//! Same shape as `crates/wasmos-audit-provider`: the crate is a
//! `cdylib` whose sole shippable output is the wasm32 component.
//! On native (`cargo check --manifest-path
//! crates/wasmos-secure-log-admin/Cargo.toml`) the
//! `wit_bindgen::generate!` macro would expand against WIT
//! signatures whose ABI only makes sense on wasm-guest. Gating
//! the whole component impl under `#[cfg(target_family = "wasm")]`
//! keeps the native `cargo check` green and lets the pure
//! [`classifier`] module carry native unit tests via `cargo test
//! --manifest-path crates/wasmos-secure-log-admin/Cargo.toml`.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

pub mod classifier;

// Wasm-only glue — wit-bindgen expansion and the guest impl.
#[cfg(target_family = "wasm")]
mod component {
    // The `admin-provider-impl` wrapper world (see `wit/world.wit`)
    // `include`s the upstream `wasmos:secure-log/admin-provider`
    // world verbatim. `generate_all` pulls every referenced
    // interface — the three `secure-log:log/*` imports and the
    // two `wasmos:secure-log/*` exports — without a manual
    // additional_derives list.
    wit_bindgen::generate!({
        path: "wit",
        world: "admin-provider-impl",
        generate_all,
    });

    use core::sync::atomic::{AtomicBool, Ordering};

    use exports::wasmos::secure_log::control::{
        EntryFields as CtrlEntryFields, Guest as ControlGuest,
        InclusionProof as CtrlInclusionProof, SegmentInfo as CtrlSegmentInfo,
    };
    use exports::wasmos::secure_log::types::{
        ControlError, StreamId, StreamPolicy, TenantId, Tier,
    };

    use secure_log::log::checkpoint as sl_checkpoint;
    use secure_log::log::log as sl_log;

    use crate::classifier::{classify, ErrorKind};

    /// Guards ADR-0020 §Load-bearing invariants #6 — every
    /// operation past `open` needs the store initialised. Guest
    /// bindings are stateless per call; a wasm-module-local
    /// `AtomicBool` is the canonical shape for "component was
    /// configured earlier in this instance's lifetime". Reset only
    /// on instance re-instantiation, which the WIT contract's
    /// "MUST be called once before any other operation" language
    /// permits.
    static STORE_OPEN: AtomicBool = AtomicBool::new(false);

    struct Component;

    impl ControlGuest for Component {
        // ---- Lifecycle -----------------------------------------

        fn open(config: String) -> Result<(), ControlError> {
            sl_log::open(&config).map_err(|msg| lift_error(&msg))?;
            STORE_OPEN.store(true, Ordering::SeqCst);
            Ok(())
        }

        // ---- Stream administration -----------------------------

        fn create_stream(policy: StreamPolicy) -> Result<(), ControlError> {
            require_open()?;
            // TODO(stream-lifecycle): `secure-log:log@0.1.0` does
            // not expose an admin-side stream-create primitive —
            // streams come into existence on first append, and the
            // upstream `store.secure-log-stream-upsert` is not
            // surfaced through the `log` interface at v0.1. The
            // tier / description encoded in `policy` is therefore
            // recorded here (validated) but not yet persisted;
            // when the substrate grows the primitive, this arm
            // forwards. Tier vocabulary check happens implicitly
            // through the enum discriminant.
            let _ = tier_vocab(policy.tier);
            let _ = rewrite_stream(&policy.stream);
            Err(ControlError::Invalid(
                "stream lifecycle not exposed via secure-log:log \
                 interface at v0.1 (TODO stream-lifecycle)"
                    .to_string(),
            ))
        }

        fn list_streams(
            _tenant: Option<TenantId>,
        ) -> Result<Vec<StreamId>, ControlError> {
            require_open()?;
            // TODO(stream-lifecycle): no `list_streams` primitive
            // on `secure-log:log@0.1.0`. Enumeration would need
            // either a substrate-side `stream-list` primitive or a
            // direct-SQL path that this WIT deliberately does not
            // grant. Returns `invalid` per ADR-0020 §"skip any that
            // the underlying secure-log interface doesn't have a
            // matching primitive for".
            Err(ControlError::Invalid(
                "stream enumeration not exposed via secure-log:log \
                 interface at v0.1 (TODO stream-lifecycle)"
                    .to_string(),
            ))
        }

        fn deprecate_stream(stream: StreamId) -> Result<(), ControlError> {
            require_open()?;
            let _ = rewrite_stream(&stream);
            // TODO(stream-lifecycle): soft-delete lands with the
            // substrate's stream-lifecycle grow.
            Err(ControlError::Invalid(
                "stream deprecation not exposed via secure-log:log \
                 interface at v0.1 (TODO stream-lifecycle)"
                    .to_string(),
            ))
        }

        // ---- Evidentiary read ----------------------------------

        fn read_entry(seqno: u64) -> Result<CtrlEntryFields, ControlError> {
            require_open()?;
            sl_log::read(seqno).map_err(|msg| lift_error(&msg))
        }

        fn read_range(
            stream: StreamId,
            from_seqno: u64,
            to_seqno: u64,
        ) -> Result<Vec<CtrlEntryFields>, ControlError> {
            require_open()?;
            if to_seqno < from_seqno {
                return Err(ControlError::Invalid(format!(
                    "read-range: reversed or empty range {from_seqno}..={to_seqno}"
                )));
            }
            let key = rewrite_stream(&stream);
            // seqnos are globally unique per ADR-0020's `read-entry`
            // docstring ("globally-unique seqno"), so a range may
            // straddle multiple streams' entries. Read every seqno
            // in [from,to] and filter to entries actually belonging
            // to the requested stream. Callers who pass a range
            // wider than the stream's dense span get a shorter
            // result than `to - from + 1` entries; that is by
            // design and mirrors the wasmosctl `read` subcommand's
            // expectations.
            let mut out = Vec::new();
            for seq in from_seqno..=to_seqno {
                let entry = sl_log::read(seq).map_err(|msg| lift_error(&msg))?;
                if entry.stream_id == key {
                    out.push(entry);
                }
            }
            Ok(out)
        }

        fn stream_head(stream: StreamId) -> Result<Option<u64>, ControlError> {
            require_open()?;
            let key = rewrite_stream(&stream);
            sl_log::head(&key).map_err(|msg| lift_error(&msg))
        }

        // ---- Segments ------------------------------------------

        fn close_segment(stream: StreamId) -> Result<CtrlSegmentInfo, ControlError> {
            require_open()?;
            let key = rewrite_stream(&stream);
            sl_log::close_segment(&key).map_err(|msg| lift_error(&msg))
        }

        fn list_segments(stream: StreamId) -> Result<Vec<CtrlSegmentInfo>, ControlError> {
            require_open()?;
            let key = rewrite_stream(&stream);
            // `secure-log:log/log.list-segments` returns
            // `list<segment-info>` directly (not a `result`), so
            // there is no bare-string error to classify here.
            Ok(sl_log::list_segments(&key))
        }

        fn read_segment(segment_id: u64) -> Result<CtrlSegmentInfo, ControlError> {
            require_open()?;
            sl_log::read_segment(segment_id).map_err(|msg| lift_error(&msg))
        }

        // ---- Integrity verification ----------------------------

        fn verify_chain(
            stream: StreamId,
            from_seqno: u64,
            to_seqno: u64,
        ) -> Result<(), ControlError> {
            require_open()?;
            let key = rewrite_stream(&stream);
            sl_log::verify_chain(&key, from_seqno, to_seqno).map_err(|msg| lift_error(&msg))
        }

        fn build_inclusion_proof(seqno: u64) -> Result<CtrlInclusionProof, ControlError> {
            require_open()?;
            sl_log::build_inclusion_proof(seqno).map_err(|msg| lift_error(&msg))
        }

        fn verify_inclusion_proof(
            proof: CtrlInclusionProof,
            expected_root: Vec<u8>,
        ) -> Result<(), ControlError> {
            // Pure function per ADR-0020 ("no store access"). We
            // still gate on `require_open()` because the underlying
            // substrate may hold shared state (encoder identity)
            // needed to hash the proof, and forwarding to a fresh
            // instance is a policy hole. Ordering is cheap.
            require_open()?;
            sl_log::verify_inclusion_proof(&proof, &expected_root)
                .map_err(|msg| lift_error(&msg))
        }

        // ---- Checkpoint signing --------------------------------

        fn sign_segment(
            identity: String,
            segment_id: u64,
        ) -> Result<(Vec<u8>, Vec<u8>), ControlError> {
            require_open()?;
            sl_checkpoint::sign_segment(&identity, segment_id).map_err(|msg| lift_error(&msg))
        }

        fn verify_segment_signature(segment_id: u64) -> Result<Vec<u8>, ControlError> {
            require_open()?;
            sl_checkpoint::verify_segment_signature(segment_id).map_err(|msg| lift_error(&msg))
        }

        fn verify_checkpoint_chain(stream: StreamId) -> Result<u32, ControlError> {
            require_open()?;
            let key = rewrite_stream(&stream);
            sl_checkpoint::verify_checkpoint_chain(&key).map_err(|msg| lift_error(&msg))
        }
    }

    export!(Component);

    // -----------------------------------------------------------
    // Policy layer — stream-id rewrite, tier vocabulary,
    // error-string → ControlError lifting.
    // -----------------------------------------------------------

    /// Rewrite a wasmos-native `stream-id { tenant, name }` to the
    /// underlying secure-log stream key. Per ADR-0020 §Load-bearing
    /// invariants #2, callers never see or supply raw secure-log
    /// stream-ids; the mapping is a runtime concern. The
    /// `"<tenant>:<name>"` shape is the one the wasmos-audit
    /// provider (ADR-0016) writes at, so admin reads compose
    /// 1-to-1 with wasmos-audit-sealed records.
    fn rewrite_stream(s: &StreamId) -> String {
        format!("{}:{}", s.tenant, s.name)
    }

    /// Map the `tier` enum to secure-log's frozen tier vocabulary.
    /// ADR-0020 §Load-bearing invariants #4 — the vocabulary strings
    /// are load-bearing for Phase 5 AEAD derivation. Kept alive here
    /// as a helper (currently only `create-stream` would consume it;
    /// documented for the substrate-grow follow-up).
    #[allow(dead_code)]
    const fn tier_vocab(t: Tier) -> &'static str {
        match t {
            Tier::Public => "public",
            Tier::Protected => "protected",
            Tier::HighlyRestricted => "highly-restricted",
        }
    }

    /// ADR-0020 §Load-bearing invariants #6 gate — every call past
    /// `open` fails as `invalid("store not opened")` if the guard
    /// flag was never set. `open` itself does not call this.
    fn require_open() -> Result<(), ControlError> {
        if STORE_OPEN.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ControlError::Invalid(
                "store not opened — call open(config) first \
                 (ADR-0020 §Load-bearing invariants #6)"
                    .to_string(),
            ))
        }
    }

    /// Bridge from the pure-native [`ErrorKind`] classifier to the
    /// wit-bindgen-generated [`ControlError`] variant. Keeping the
    /// two apart lets the classifier be exhaustively unit-tested on
    /// native (see `classifier::tests`) without pulling
    /// wit-bindgen's wasm-only generated types into the native
    /// compile.
    fn lift_error(msg: &str) -> ControlError {
        match classify(msg) {
            ErrorKind::NotAuthorized => ControlError::NotAuthorized(msg.to_string()),
            ErrorKind::NotFound => ControlError::NotFound(msg.to_string()),
            ErrorKind::IntegrityViolation => {
                ControlError::IntegrityViolation(msg.to_string())
            }
            ErrorKind::Invalid => ControlError::Invalid(msg.to_string()),
            ErrorKind::Backend => ControlError::Backend(msg.to_string()),
        }
    }
}
