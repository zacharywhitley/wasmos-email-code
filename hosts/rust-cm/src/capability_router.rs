//! ADR-0026 §S1 — `CapabilityRouter` trait + `RejectAllRouter` default.
//!
//! wasmcm's `component-runtime.instantiate` today rejects any
//! non-empty `caps: Vec<Capability>` because there is no host-side
//! interpretation of the WIT `capability` record — the record's
//! docstring at `wit/adr-014/component-runtime.wit:85` says
//! "Interpretation is host-side" but the crate ships no lookup.
//! This module lifts that limitation by introducing a host-supplied
//! trait: an embedder that wants to accept non-empty caps registers
//! a [`CapabilityRouter`] via [`crate::CoreEngineView::capability_router`],
//! and each cap flows through the router before the instantiate
//! proceeds. The default [`RejectAllRouter`] preserves the pre-ADR-0026
//! behavior — any non-empty caps list errors — so embedders that do
//! not opt in see no change.
//!
//! # Cross-crate contract
//!
//! The concrete router impl lives outside this crate — wasmos-runtime
//! ships [`WasmosCapabilityRouter`][wasmos] which consults its
//! `CapabilityAuthority` per ADR-0011 + ADR-0012. Other wasm-cm
//! embedders (JVM lane, browser lane) will provide their own impls
//! against the same trait. The dependency-inversion shape mirrors
//! `wasmos-component-manager::LinkerBuilder` (ADR-0021) on the
//! native lane — trait upstream, concrete impl downstream, no
//! wasmos deps leak into wasm-cm.
//!
//! [wasmos]: https://

use std::sync::Arc;

use crate::bindings::wasmcm::host::types as crt;

/// Host-supplied translator that turns one WIT `Capability` into
/// a runtime-guest-consumable [`TranslatedCap`]. Called once per
/// entry in the `caps` list an
/// [`crate::bindings::wasmcm::host::component_runtime::Host::instantiate`]
/// invocation receives.
///
/// # Sync contract
///
/// `translate` is sync — matches the sync `Host::instantiate`
/// contract wasmtime's component-model bindgen produces. A router
/// impl whose backing store (authority, discovery, etc.) is async
/// runs `tokio::runtime::Handle::block_on` internally; the ADR
/// deliberately does not force `async fn` on this trait because
/// doing so would ripple through every embedder's wasmtime binding.
///
/// # Send + Sync
///
/// Required because the router lives on the host store state (which
/// wasmtime's `Store<T>` holds behind `Arc`) and gets cloned into
/// every per-invoke [`crate::ComponentRuntimeHostView`] projection.
///
/// See `docs/adr/ADR-0026-capability-translation.md` in the wasmos
/// repo for the full contract + rejected alternatives.
pub trait CapabilityRouter: Send + Sync {
    /// Translate one WIT capability into a runtime-guest-consumable
    /// grant record. `Ok(TranslatedCap)` on Permit; `Err(...)` per
    /// [`RouterError`] on any failure. Any error aborts the whole
    /// instantiate — partial-grant instantiate would leave the
    /// guest with a cap set that does not match what the operator
    /// authorised.
    ///
    /// # Errors
    ///
    /// See [`RouterError`] for the enumerated failure modes.
    fn translate(&self, cap: &crt::Capability) -> Result<TranslatedCap, RouterError>;
}

/// Runtime-guest-consumable translation of one WIT capability.
/// Concrete shape of `frame_bytes` is router-defined + opaque to
/// wasm-cm itself; wasm-cm just concatenates the frames into the
/// imports envelope it hands the runtime-guest.
#[derive(Debug, Clone)]
pub struct TranslatedCap {
    /// Router-supplied canonical form of the cap's name. wasmos's
    /// [`WasmosCapabilityRouter`][wasmos] fills this with the
    /// ADR-0012 cap-string the WIT `name` resolved to; other
    /// embedders may echo the WIT `name` verbatim. Exposed so
    /// wasm-cm can log the resolved name in audit trails.
    ///
    /// [wasmos]: https://
    pub resolved_name: String,
    /// Opaque router-emitted bytes destined for the runtime-guest's
    /// imports frame. wasm-cm neither inspects nor validates these
    /// beyond passing them to
    /// [`crate::component_runtime::RuntimeGuest::instantiate_component_with_imports`].
    pub frame_bytes: Vec<u8>,
}

/// Enumerated failure modes for [`CapabilityRouter::translate`].
/// Every variant aborts the caller's `instantiate` — a router deny
/// or an unknown cap surfaces as a wasm-cm-level
/// `component-runtime.error` the guest observes.
#[derive(Debug, Clone)]
pub enum RouterError {
    /// The authority (or equivalent policy engine) returned a Deny
    /// verdict. Carries the deny reason as the authority formatted
    /// it so the instantiate error surfaces something operators can
    /// act on.
    Denied(String),
    /// The WIT `name` did not resolve to any known capability. Carries
    /// the offending name so operators can tell typos from missing
    /// translations.
    Unknown(String),
    /// Translation-side plumbing failure — malformed scope, encoder
    /// error, principal-resolution error, etc.
    Internal(String),
}

impl RouterError {
    /// Format the error as a short operator-facing string. Used by
    /// the wasm-cm [`crate::bindings::wasmcm::host::component_runtime::Host::instantiate`]
    /// implementation to build the `unsupported` diagnostic when
    /// translation aborts.
    #[must_use]
    pub fn as_diagnostic(&self) -> String {
        match self {
            Self::Denied(reason) => format!("capability denied: {reason}"),
            Self::Unknown(name) => format!("unknown capability: {name}"),
            Self::Internal(msg) => format!("capability router internal error: {msg}"),
        }
    }
}

/// Default [`CapabilityRouter`] — rejects every translation attempt.
/// The [`crate::CoreEngineView::capability_router`] default returns
/// `None`, which the instantiate call site treats as "no router
/// wired" and fails any non-empty caps list with the same
/// diagnostic this router would produce. Reject-all is the safe
/// default because embedders that have not opted in should not
/// silently grant anything.
///
/// Concrete embedders that want to accept caps should either
/// implement their own [`CapabilityRouter`] and return it from
/// [`crate::CoreEngineView::capability_router`], or use one of the
/// pre-built impls (wasmos-runtime ships `WasmosCapabilityRouter`).
#[derive(Debug, Clone, Default)]
pub struct RejectAllRouter;

impl RejectAllRouter {
    /// Fresh reject-all router. Zero-sized; construction is free.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl CapabilityRouter for RejectAllRouter {
    fn translate(&self, cap: &crt::Capability) -> Result<TranslatedCap, RouterError> {
        // Report the specific name in the error so operators can
        // see which cap the guest tried to acquire against a
        // no-router-wired host. Distinct from the pre-ADR-0026
        // "MVP requires empty caps" message because the shape of
        // the failure is different — the router IS wired (to the
        // reject-all default), it just rejects everything.
        Err(RouterError::Unknown(cap.name.clone()))
    }
}

/// Convenience — a router that accepts every cap and produces an
/// empty frame. Useful in wasm-cm's own tests + downstream tests
/// that want to exercise the non-empty-caps path without a real
/// authority attached. Never register this in production — it
/// bypasses every check the ADR contemplates.
#[derive(Debug, Clone, Default)]
pub struct AllowAllRouterTestOnly;

impl AllowAllRouterTestOnly {
    /// Fresh permissive router. Test-only — the type name is what
    /// it is on purpose.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl CapabilityRouter for AllowAllRouterTestOnly {
    fn translate(&self, cap: &crt::Capability) -> Result<TranslatedCap, RouterError> {
        Ok(TranslatedCap {
            resolved_name: cap.name.clone(),
            frame_bytes: Vec::new(),
        })
    }
}

/// Shared handle type used by the [`crate::CoreEngineView::capability_router`]
/// method + the projection field on [`crate::ComponentRuntimeHostView`].
/// Aliased so a signature change (adding a `Weak` variant, etc.)
/// only touches one place.
pub type SharedCapabilityRouter = Arc<dyn CapabilityRouter>;

/// Concatenate router-emitted per-cap frames into the single frame
/// [`crate::component_runtime::RuntimeGuest::instantiate_component_with_imports`]
/// consumes. Layout (v1):
///
/// ```text
/// | u32 LE: number-of-caps N |
/// for each of N caps:
///     | u32 LE: len(resolved_name) | UTF-8 name bytes |
///     | u32 LE: len(frame_bytes)   | opaque router bytes |
/// ```
///
/// The layout is deliberately length-prefixed on both fields so a
/// runtime-guest that only cares about names (dropping payloads) can
/// walk the frame without a router-side schema. Empty translated
/// list produces a 4-byte frame carrying `[0, 0, 0, 0]` — distinct
/// from the "no-imports fast path" that never calls
/// `instantiate_component_with_imports` at all.
///
/// The encoder is public because Slice F.3's `WasmosCapabilityRouter`
/// tests need to inspect the exact bytes an end-to-end pass produces.
#[must_use]
pub fn encode_translated_caps_frame(caps: &[TranslatedCap]) -> Vec<u8> {
    // Preallocate: 4 (count) + per-cap (4 name len + name + 4 body len + body).
    let approx = 4
        + caps
            .iter()
            .map(|c| 4 + c.resolved_name.len() + 4 + c.frame_bytes.len())
            .sum::<usize>();
    let mut out = Vec::with_capacity(approx);
    // Saturating cast — a caps.len() beyond u32::MAX is not a real
    // shape; a router deny would have fired long before this point.
    let count = u32::try_from(caps.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_le_bytes());
    for cap in caps {
        let name_bytes = cap.resolved_name.as_bytes();
        let name_len = u32::try_from(name_bytes.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(name_bytes);
        let body_len = u32::try_from(cap.frame_bytes.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&body_len.to_le_bytes());
        out.extend_from_slice(&cap.frame_bytes);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_cap(name: &str) -> crt::Capability {
        crt::Capability {
            name: name.to_string(),
            scope: None,
        }
    }

    #[test]
    fn reject_all_router_rejects_with_unknown_naming_the_cap() {
        let router = RejectAllRouter::new();
        let err = router
            .translate(&a_cap("wasmos:host/timers/now"))
            .expect_err("must reject");
        match err {
            RouterError::Unknown(name) => {
                assert_eq!(name, "wasmos:host/timers/now");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn allow_all_test_only_router_produces_empty_frame() {
        let router = AllowAllRouterTestOnly::new();
        let cap = a_cap("wasi:filesystem");
        let translated = router.translate(&cap).expect("permit");
        assert_eq!(translated.resolved_name, "wasi:filesystem");
        assert!(translated.frame_bytes.is_empty());
    }

    #[test]
    fn encode_translated_caps_frame_empty_list_is_four_zero_bytes() {
        // Empty list encodes as `[0, 0, 0, 0]` — the caps-count
        // prefix carrying zero. Distinct from "no imports frame"
        // (which the instantiate call site handles by taking the
        // fast path and never calling this encoder).
        assert_eq!(encode_translated_caps_frame(&[]), vec![0, 0, 0, 0]);
    }

    #[test]
    fn encode_translated_caps_frame_layout_matches_v1_spec() {
        // Two caps — one with a body, one with an empty body. Walk
        // the resulting bytes against the documented v1 layout.
        let caps = vec![
            TranslatedCap {
                resolved_name: "wasmos:host/timers/now".into(),
                frame_bytes: vec![0xAA, 0xBB, 0xCC],
            },
            TranslatedCap {
                resolved_name: "wasi:foo".into(),
                frame_bytes: Vec::new(),
            },
        ];
        let frame = encode_translated_caps_frame(&caps);
        // count = 2
        assert_eq!(&frame[0..4], &2u32.to_le_bytes());
        let name_a = b"wasmos:host/timers/now";
        let name_a_len = u32::try_from(name_a.len()).unwrap();
        // name-len for cap 0
        assert_eq!(&frame[4..8], &name_a_len.to_le_bytes());
        assert_eq!(&frame[8..8 + name_a.len()], name_a);
        let body_a_off = 8 + name_a.len();
        assert_eq!(&frame[body_a_off..body_a_off + 4], &3u32.to_le_bytes());
        assert_eq!(&frame[body_a_off + 4..body_a_off + 4 + 3], &[0xAA, 0xBB, 0xCC]);
        let cap_b_off = body_a_off + 4 + 3;
        let name_b = b"wasi:foo";
        let name_b_len = u32::try_from(name_b.len()).unwrap();
        assert_eq!(&frame[cap_b_off..cap_b_off + 4], &name_b_len.to_le_bytes());
        assert_eq!(
            &frame[cap_b_off + 4..cap_b_off + 4 + name_b.len()],
            name_b
        );
        let body_b_off = cap_b_off + 4 + name_b.len();
        assert_eq!(&frame[body_b_off..body_b_off + 4], &0u32.to_le_bytes());
        // No trailing bytes.
        assert_eq!(frame.len(), body_b_off + 4);
    }

    #[test]
    fn router_error_diagnostic_naming() {
        assert_eq!(
            RouterError::Denied("no grant".into()).as_diagnostic(),
            "capability denied: no grant"
        );
        assert_eq!(
            RouterError::Unknown("wasi:foo".into()).as_diagnostic(),
            "unknown capability: wasi:foo"
        );
        assert_eq!(
            RouterError::Internal("scope parse".into()).as_diagnostic(),
            "capability router internal error: scope parse"
        );
    }
}
