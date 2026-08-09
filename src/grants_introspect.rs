//! ADR-0026 §Rollout F.6c — native-lane guest-facing grants
//! introspection.
//!
//! Guests instantiated via `wasmos.components.instantiate(caps: [...])`
//! import [`wasmos::host::grants_introspect_wit`] to enumerate their
//! own router-resolved grants from inside the sandbox. The interface
//! is always live on the runtime linker (always-on tier of the F.5b/c
//! scoped linker) so a guest can defensively call `list-grants()` /
//! `has-grant()` without needing a grant on the interface itself.
//!
//! # Per-instance binding
//!
//! Grants live in [`HostState::grants`], populated at instantiate
//! time by
//! [`crate::component_manager_boot::RuntimeLinkerBuilder::build_store_state_with_instance_grants`].
//! Instances created via the pre-F.6c path see an empty vector —
//! the interface still resolves cleanly and returns an empty list.
//!
//! # Trust model
//!
//! Host is the single source of truth: the guest cannot forge or
//! mutate its grant list from within the sandbox. Matches the
//! `invocation-context` / `audit-scope` posture (see [`crate::
//! host_invocation`] for the reference impl).
//!
//! # WasmCm lane
//!
//! Deferred as F.6d — the runtime-guest's host-callback dispatch
//! chain needs to identify which instance is calling before it can
//! route the query to the right grants table. F.6a already stores
//! the grants on the runtime-guest state (`instance_grants`); F.6d
//! wires the WIT surface through the runtime-guest.

use wasmtime::component::Linker;

use crate::{HostData, HostState};

wasmtime::component::bindgen!({
    inline: r#"
        package wasmos:grants-introspect-bindings@0.1.0;
        world grants-introspect-world {
            import wasmos:host/grants-introspect@0.1.0;
        }
    "#,
    path: "wit",
});

pub use wasmos::host::grants_introspect as grants_introspect_wit;

/// ADR-0026 §Rollout F.6c — one grant row exposed to the guest via
/// [`grants_introspect_wit::Host::list_grants`]. Pure data — the
/// dispatcher populates a `Vec<GuestGrant>` from the router's
/// `TranslatedCap` output and hands it to
/// [`HostState::with_instance_grants`].
///
/// Deliberately narrower than the wasm-cm-side `GrantRecord`
/// (which also lands as part of F.6a): this shape has to match
/// wit-bindgen's generated `Grant` record exactly, so we keep it
/// separate from any cross-repo type to avoid surprising the
/// bindgen output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestGrant {
    /// ADR-0012 cap-string the router resolved to.
    pub name: String,
    /// Router-emitted opaque bytes (embedder-defined encoding).
    pub body: Vec<u8>,
}

impl HostState {
    /// Attach a fresh grants list to this store state. Called from
    /// the runtime linker builder's F.6c
    /// `build_store_state_with_instance_grants` path so per-instance grants
    /// reach the guest via the `grants-introspect` interface.
    ///
    /// Overwrites any previously-attached grants — one instance
    /// gets one grants list. Empty vec is valid: matches instances
    /// created without a `caps` list (the interface still resolves
    /// and returns an empty vector).
    #[must_use]
    pub fn with_instance_grants(mut self, grants: Vec<GuestGrant>) -> Self {
        self.instance_grants = grants;
        self
    }

    /// Test-only accessor for the ambient grants list. Production
    /// consumers reach it through the `wasmos:host/grants-introspect`
    /// interface via `list-grants()` / `has-grant()`.
    #[must_use]
    pub fn instance_grants_ref(&self) -> &[GuestGrant] {
        &self.instance_grants
    }
}

impl grants_introspect_wit::Host for HostState {
    fn list_grants(&mut self) -> Vec<grants_introspect_wit::Grant> {
        self.instance_grants
            .iter()
            .map(|g| grants_introspect_wit::Grant {
                name: g.name.clone(),
                body: g.body.clone(),
            })
            .collect()
    }

    fn has_grant(&mut self, name: String) -> bool {
        self.instance_grants.iter().any(|g| g.name == name)
    }
}

/// Register `wasmos:host/grants-introspect@0.1.0` on `linker`.
/// Always-on: the interface returns an empty list for pre-F.6c
/// instances, so registering it unconditionally has no observable
/// downside and lets defensive workloads always find the import
/// resolved.
///
/// # Errors
/// Any wasmtime linker error surfaced by the underlying `add_to_linker`
/// (typically a duplicate registration).
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    grants_introspect_wit::add_to_linker::<T, HostData>(linker, getter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_grants_returns_ambient_records() {
        let mut s = HostState::new().with_instance_grants(vec![
            GuestGrant {
                name: "wasmos:host/kv".into(),
                body: vec![1, 2, 3],
            },
            GuestGrant {
                name: "wasmos:host/timers/now".into(),
                body: vec![],
            },
        ]);
        let out = <HostState as grants_introspect_wit::Host>::list_grants(&mut s);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "wasmos:host/kv");
        assert_eq!(out[0].body, vec![1, 2, 3]);
        assert_eq!(out[1].name, "wasmos:host/timers/now");
        assert!(out[1].body.is_empty());
    }

    #[test]
    fn list_grants_returns_empty_on_pre_f6c_state() {
        let mut s = HostState::new();
        let out = <HostState as grants_introspect_wit::Host>::list_grants(&mut s);
        assert!(out.is_empty());
    }

    #[test]
    fn has_grant_exact_match_only() {
        let mut s = HostState::new().with_instance_grants(vec![GuestGrant {
            name: "wasmos:host/kv".into(),
            body: vec![],
        }]);
        // Exact match.
        assert!(<HostState as grants_introspect_wit::Host>::has_grant(
            &mut s,
            "wasmos:host/kv".into()
        ));
        // Sub-path does NOT match — F.6c matches string equality
        // per the WIT docstring.
        assert!(!<HostState as grants_introspect_wit::Host>::has_grant(
            &mut s,
            "wasmos:host/kv/get".into()
        ));
        // Non-match.
        assert!(!<HostState as grants_introspect_wit::Host>::has_grant(
            &mut s,
            "wasmos:host/network".into()
        ));
    }

    #[test]
    fn add_to_linker_registers_cleanly() {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        let engine = wasmtime::Engine::new(&cfg).unwrap();
        let mut linker: Linker<HostState> = Linker::new(&engine);
        add_to_linker(&mut linker, |s| s).expect("registration must succeed");
    }
}
