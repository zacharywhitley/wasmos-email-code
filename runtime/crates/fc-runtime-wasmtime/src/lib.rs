//! FortuneCookie wasmtime-backed executor — scaffold.
//!
//! Normative references:
//!
//! * FC-0005 § Phase 6 — Execute the authorization graph.
//! * FC-0010 § Instantiation models — the model this crate is a stub
//!   for; see § Scope below for what is deferred.
//!
//! ## What this crate does
//!
//! [`WasmtimeExecutor::execute`] takes an [`fc_verify::Verification`]
//! (envelope framed, signature table parsed, manifest canonically
//! parsed, graph built, components resolved — FC-0005 Phases 1..5
//! complete) and runs its *verify* nodes as WebAssembly Components:
//!
//! 1. Compile each [`fc_manifest::ComponentRole::Verify`] component's
//!    resolved bytes into a [`wasmtime::component::Component`].
//! 2. Instantiate the component in an isolated [`wasmtime::Store`]
//!    using an empty [`wasmtime::component::Linker`] — the scaffold
//!    world imports nothing, so no host functions or WASI adapters are
//!    linked.
//! 3. Look up the exported function `verify` with signature
//!    `func() -> u32` and call it. The `u32` value is interpreted per
//!    [`decision_from_wasm_code`]:
//!
//!    | Wasm return | [`fc_context::Decision`]                       |
//!    | ----------- | ---------------------------------------------- |
//!    | `0`         | [`fc_context::Decision::Allow`]                |
//!    | `1`         | [`fc_context::Decision::Deny`] with generic reason |
//!    | `2`         | [`fc_context::Decision::Abstain`]              |
//!    | anything else | [`WasmtimeExecutorError::UnknownDecisionCode`] |
//!
//! 4. After every Verify component has run, aggregate the collected
//!    [`fc_context::Decision`]s with [`fc_context::aggregate_decision`]
//!    and return a [`fc_runtime::RuntimeResult`] mirroring
//!    [`fc_runtime::Executor`]'s shape.
//!
//! The Verify components share the same aggregation semantics as
//! [`fc_runtime::Executor`] — decisions are collected in the order the
//! executor observed them, and a `Deny` short-circuits every subsequent
//! Verify invocation.
//!
//! ## Scope — what is deliberately NOT here
//!
//! This crate is a **narrow scaffold**. The intent is to prove that
//! wasmtime can execute a FortuneCookie component end-to-end against
//! the existing verification pipeline. Everything else is a follow-on:
//!
//! * **Only `Verify` is implemented.** A manifest containing
//!   [`fc_manifest::ComponentRole::Produce`],
//!   [`fc_manifest::ComponentRole::Authorize`], or
//!   [`fc_manifest::ComponentRole::Explain`] components fails fast with
//!   [`WasmtimeExecutorError::UnsupportedRole`]. `Delegate` is silently
//!   skipped (matching [`fc_runtime::Executor`]).
//! * **No `context` resource.** The FC-0004 `fortunecookie:core/context`
//!   resource requires a host implementation of `ctx.get`, `ctx.all`,
//!   `ctx.now`, etc. The scaffold component takes no arguments, sees no
//!   attribute bag, and exposes no per-component config. Threading
//!   through the full FC-0004 `verifier` world is the next milestone.
//! * **No baseline WASI imports.** The FC-0004 world names
//!   `wasi:clocks/wall-clock@0.2.3`, `wasi:clocks/monotonic-clock@0.2.3`,
//!   and `wasi:random/random@0.2.3` as baseline imports. The scaffold's
//!   test component imports nothing.
//! * **No capability materialisation.** FC-0010's broker integration —
//!   turning [`fc_broker::RequestedGrant`]s into typed host resources
//!   linked into the guest's import set — is out of scope here.
//! * **No CPU / memory limits.** The scaffold does not install
//!   [`wasmtime::ResourceLimiter`] or gas metering. Long-running
//!   guests will loop indefinitely.
//! * **No framing attributes.** [`fc_runtime::Executor`] seeds
//!   `fc.cookie.id` and `fc.cookie.issuer`. The scaffold has no context
//!   to seed them into.
//!
//! Everything the scaffold does not implement is nevertheless
//! *reachable* — [`WasmtimeExecutor::execute`] validates upfront that
//! the manifest only contains supported roles, and its shape is
//! designed to grow into a broker-integrated executor without breaking
//! callers.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use fc_context::{aggregate_decision, Attributes, Decision, DenyReason};
use fc_manifest::ComponentRole;
use fc_runtime::RuntimeResult;
use fc_verify::Verification;
use thiserror::Error;

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

/// Wasm return code interpreted as [`fc_context::Decision::Allow`].
///
/// Kept as a public constant so a guest author can `#include` or
/// hard-code the same discriminant without redefining it. The mapping is
/// a scaffold convention — the real component-model shape is the FC-0004
/// `decision` variant, wired in a follow-on crate.
pub const WASM_DECISION_ALLOW: u32 = 0;

/// Wasm return code interpreted as [`fc_context::Decision::Deny`] with a
/// synthetic [`fc_context::DenyReason`] (`code = "fc.wasm.deny"`).
pub const WASM_DECISION_DENY: u32 = 1;

/// Wasm return code interpreted as [`fc_context::Decision::Abstain`].
pub const WASM_DECISION_ABSTAIN: u32 = 2;

/// The [`fc_context::DenyReason::code`] emitted when a Verify component
/// returns [`WASM_DECISION_DENY`]. Follow-on work that plumbs the real
/// `decision` variant will replace this with the guest-supplied
/// `deny-reason.code`.
pub const WASM_DENY_CODE: &str = "fc.wasm.deny";

/// The [`fc_context::DenyReason::message`] emitted when a Verify
/// component returns [`WASM_DECISION_DENY`].
pub const WASM_DENY_MESSAGE: &str = "verify component returned deny";

/// Errors surfaced by [`WasmtimeExecutor::new`], [`WasmtimeExecutor::with_config`],
/// and [`WasmtimeExecutor::execute`]. Each variant maps to a concrete
/// FC-0005 Phase 6 failure class or a wasmtime-runtime failure.
#[derive(Debug, Error)]
pub enum WasmtimeExecutorError {
    /// The wasmtime engine failed to accept the configuration, or
    /// component compilation / instantiation / call failed. The `String`
    /// is wasmtime's rendered diagnostic — [`wasmtime::Error`] does not
    /// implement [`core::error::Error`] (see the type's own docs on
    /// trait-coherence trade-offs), so we cannot wrap it directly with
    /// `#[from]`. Stringifying loses the error chain but keeps this
    /// error `Send + Sync + 'static` without a `Box<dyn Error>` layer.
    #[error("wasmtime: {0}")]
    Wasmtime(String),

    /// The component's bytes did not parse as a valid Component-Model
    /// component. Distinct from [`Self::Wasmtime`] so callers can tell
    /// "guest-supplied bytes are malformed" from "the runtime itself
    /// failed".
    #[error("component parse: {0}")]
    ComponentParse(String),

    /// A Verify component did not export a function named `verify`.
    /// Bytes may otherwise be a valid component.
    #[error("component missing `verify` export")]
    MissingVerifyExport,

    /// The component exported `verify` but with a signature other than
    /// `func() -> u32` — the scaffold ABI. Bytes are otherwise valid.
    #[error("component `verify` export has unexpected signature")]
    VerifyExportBadSignature,

    /// A component in the manifest declares a role the scaffold does
    /// not implement yet (see the module docs § Scope). The payload
    /// carries the component's `component-decl.name`.
    #[error("unsupported role for component `{0}`: only Verify is implemented today")]
    UnsupportedRole(String),

    /// A Verify component returned a `u32` outside the documented
    /// [`WASM_DECISION_ALLOW`] / [`WASM_DECISION_DENY`] /
    /// [`WASM_DECISION_ABSTAIN`] range.
    #[error("verify component returned unknown decision code {0}")]
    UnknownDecisionCode(u32),

    /// A guest trap during execution. The `String` is wasmtime's
    /// diagnostic — usually a wasm-level stack trace plus a trap code.
    #[error("execution trap: {0}")]
    Trap(String),

    /// The manifest references a component id whose bytes were not
    /// resolved in [`fc_verify::Verification::components`]. Reachable
    /// only if the caller hands in a hand-built [`Verification`] with a
    /// mismatched components map; [`fc_verify::Verifier::verify`]
    /// upholds the invariant that every declared component id has an
    /// entry.
    #[error("component bytes missing for `{0}`")]
    MissingComponentBytes(String),
}

/// Wasmtime-backed executor for FC-0005 Phase 6 Verify components.
///
/// Construct with [`Self::new`] (default [`wasmtime::Config`]) or
/// [`Self::with_config`] (custom [`wasmtime::Config`]) and call
/// [`Self::execute`] against an [`fc_verify::Verification`].
///
/// The engine is stored by value — [`wasmtime::Engine`] is designed as
/// a long-lived, shareable handle. A single [`WasmtimeExecutor`] can
/// be reused across many verifications; the [`wasmtime::Store`] for
/// each component instantiation is fresh per call.
pub struct WasmtimeExecutor {
    engine: Engine,
}

impl std::fmt::Debug for WasmtimeExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmtimeExecutor").finish_non_exhaustive()
    }
}

impl WasmtimeExecutor {
    /// Construct an executor with wasmtime's default synchronous
    /// [`wasmtime::Config`].
    ///
    /// # Errors
    ///
    /// [`WasmtimeExecutorError::Wasmtime`] if wasmtime rejects the
    /// default configuration on this host (extremely unlikely — the
    /// primary reason it would fail is a linker error, which would have
    /// shown up at load time).
    pub fn new() -> Result<Self, WasmtimeExecutorError> {
        Self::with_config(wasmtime::Config::new())
    }

    /// Construct an executor from a caller-supplied [`wasmtime::Config`].
    ///
    /// Callers use this hook to opt into features the scaffold does not
    /// require by default — pooling allocators, custom cache directories,
    /// fuel metering. The scaffold itself only requires that the
    /// `component-model` feature bit remains enabled (it is on by
    /// default in [`wasmtime::Config::new`]).
    ///
    /// # Errors
    ///
    /// [`WasmtimeExecutorError::Wasmtime`] if wasmtime rejects the
    /// configuration.
    pub fn with_config(config: wasmtime::Config) -> Result<Self, WasmtimeExecutorError> {
        let engine =
            Engine::new(&config).map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        Ok(Self { engine })
    }

    /// A shared reference to the executor's [`wasmtime::Engine`].
    ///
    /// Callers plumbing wasmtime elsewhere in their process (fuel
    /// meters, JIT cache warmup, cross-executor sharing) reuse this
    /// handle. [`wasmtime::Engine`] is intended to be shared —
    /// duplicating it defeats the JIT cache.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Execute the verification's graph.
    ///
    /// Currently supports Verify components only — see the module docs
    /// § Scope. Produce / Authorize / Explain components in the
    /// manifest fail fast with [`WasmtimeExecutorError::UnsupportedRole`];
    /// Delegate components are silently skipped (matching
    /// [`fc_runtime::Executor`]).
    ///
    /// The returned [`fc_runtime::RuntimeResult`] is populated as
    /// follows:
    ///
    /// * [`fc_runtime::RuntimeResult::decision`] — the aggregated
    ///   decision under [`fc_context::aggregate_decision`].
    /// * [`fc_runtime::RuntimeResult::grants`] — always empty (no
    ///   Authorize support).
    /// * [`fc_runtime::RuntimeResult::attributes`] — always empty (no
    ///   Produce support and no framing seeding).
    /// * [`fc_runtime::RuntimeResult::explanation`] — always `None`
    ///   (no Explain support).
    ///
    /// # Errors
    ///
    /// See the [`WasmtimeExecutorError`] variants — any error means
    /// wasmtime instantiation, component parsing, or the scaffold ABI
    /// contract failed. A [`fc_context::Decision::Deny`] output from
    /// the guest is a **success** for this method: it travels through
    /// [`fc_runtime::RuntimeResult::decision`], not through the
    /// `Result` channel (matching FC-0005 § Failure semantics — a
    /// policy denial is not a runtime error).
    pub fn execute(
        &self,
        verification: &Verification,
    ) -> Result<RuntimeResult, WasmtimeExecutorError> {
        // -----------------------------------------------------------------
        // 0. Validate every non-delegate component role up-front so
        //    downstream code never has to think about mixed-role
        //    manifests. UnsupportedRole is a hard scaffold limit —
        //    callers with Produce/Authorize/Explain must use
        //    `fc_runtime::Executor` for now.
        // -----------------------------------------------------------------
        for comp in &verification.manifest.components {
            match comp.role {
                ComponentRole::Verify => {}
                ComponentRole::Delegate => {} // silently skipped
                ComponentRole::Produce
                | ComponentRole::Authorize
                | ComponentRole::Explain => {
                    return Err(WasmtimeExecutorError::UnsupportedRole(comp.name.clone()));
                }
            }
        }

        // -----------------------------------------------------------------
        // 1. Walk the graph in verify order (topological, restricted to
        //    verify + authorize roles). Verify is the only role we run.
        //    Once a component returns Deny, subsequent Verify calls are
        //    skipped — mirrors fc_runtime::Executor's short-circuit.
        // -----------------------------------------------------------------
        let mut decisions: Vec<Decision> = Vec::new();
        let mut denied = false;

        for &nid in verification.graph.verify_order() {
            let comp = &verification.manifest.components[nid.index() as usize];
            if comp.role != ComponentRole::Verify {
                // verify_order() also emits Authorize nodes; UnsupportedRole
                // already screened them above but the branch keeps the
                // executor robust against a future graph-order change.
                continue;
            }
            if denied {
                continue;
            }

            let bytes = verification.components.get(&comp.id).ok_or_else(|| {
                WasmtimeExecutorError::MissingComponentBytes(hex_encode(&comp.id))
            })?;

            let decision = self.run_verify(bytes)?;
            if matches!(decision, Decision::Deny(_)) {
                denied = true;
            }
            decisions.push(decision);
        }

        let final_decision = aggregate_decision(&decisions);

        Ok(RuntimeResult {
            decision: final_decision,
            grants: Vec::new(),
            attributes: Attributes::default(),
            explanation: None,
        })
    }

    /// Instantiate `bytes` as a component, call its `verify` export,
    /// and interpret the returned `u32`.
    fn run_verify(&self, bytes: &[u8]) -> Result<Decision, WasmtimeExecutorError> {
        // Component::new accepts either raw component bytes or, if the
        // `wat` feature is enabled on wasmtime, WAT source. The
        // workspace pin does *not* enable `wat` on wasmtime; callers
        // wanting to hand in WAT must pre-compile it with the `wat`
        // crate (see the tests).
        let component = Component::new(&self.engine, bytes)
            .map_err(|e| WasmtimeExecutorError::ComponentParse(e.to_string()))?;

        // Fresh store per verify — components are stateless per FC-0005;
        // sharing a store between calls would leak guest memory and
        // globals across otherwise independent verifications.
        let mut store = Store::new(&self.engine, ());

        // Empty linker — the scaffold world imports nothing. Any
        // component whose import list is non-empty will fail to
        // instantiate here with a "unknown import" error surfaced
        // via `WasmtimeExecutorError::Wasmtime`.
        let linker: Linker<()> = Linker::new(&self.engine);

        let instance = linker
            .instantiate(&mut store, &component)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        // The `verify` export is looked up by name at the component
        // boundary. `get_typed_func::<(), (u32,)>` binds the caller side
        // of the canonical ABI: no parameters, one u32 result.
        let verify = instance
            .get_typed_func::<(), (u32,)>(&mut store, "verify")
            .map_err(|e| {
                // Wasmtime returns a single anyhow error for both
                // "export missing" and "signature mismatch". We
                // distinguish by inspecting the message — good enough
                // for a scaffold. A follow-on pass can use
                // `Instance::get_func` + type inspection to make this
                // strict.
                // Wasmtime 46 renders the missing-export diagnostic as
                // "failed to find function export `<name>`" and the
                // signature-mismatch diagnostic as
                // "type mismatch for function `<name>`", among other
                // wording variants. Substring detection is a pragmatic
                // scaffold — a follow-on pass can walk `Instance::exports`
                // to make this strict without touching callers.
                let msg = e.to_string();
                let lowered = msg.to_ascii_lowercase();
                if lowered.contains("failed to find") || lowered.contains("no export") {
                    WasmtimeExecutorError::MissingVerifyExport
                } else if lowered.contains("type mismatch")
                    || lowered.contains("incompatible")
                {
                    WasmtimeExecutorError::VerifyExportBadSignature
                } else {
                    WasmtimeExecutorError::Wasmtime(msg)
                }
            })?;

        let (code,) = verify.call(&mut store, ()).map_err(|e| {
            // wasmtime returns a Trap wrapped in its own Error type for
            // guest traps. `downcast_ref` walks the error's source chain
            // so we can distinguish a guest trap ("unreachable executed",
            // "out of bounds") from a host-side wasmtime failure and
            // route them into distinct variants — auditors want to log
            // "guest misbehaviour" separately from "runtime failure".
            if e.downcast_ref::<wasmtime::Trap>().is_some() {
                WasmtimeExecutorError::Trap(e.to_string())
            } else {
                WasmtimeExecutorError::Wasmtime(e.to_string())
            }
        })?;

        // `TypedFunc::post_return` is deprecated as of wasmtime 46 (the
        // engine now calls the guest's `post-return` implicitly on the
        // next invocation). We skip the explicit call — a future
        // wasmtime release will remove the method entirely.

        decision_from_wasm_code(code)
    }
}

/// Map the scaffold-ABI `u32` a Verify component returns onto a
/// [`fc_context::Decision`]. Public so guest authors and test fixtures
/// can share the same interpretation.
///
/// # Errors
///
/// [`WasmtimeExecutorError::UnknownDecisionCode`] for any value other
/// than [`WASM_DECISION_ALLOW`] / [`WASM_DECISION_DENY`] /
/// [`WASM_DECISION_ABSTAIN`].
pub fn decision_from_wasm_code(code: u32) -> Result<Decision, WasmtimeExecutorError> {
    match code {
        WASM_DECISION_ALLOW => Ok(Decision::Allow),
        WASM_DECISION_DENY => Ok(Decision::Deny(DenyReason {
            code: WASM_DENY_CODE.to_string(),
            message: WASM_DENY_MESSAGE.to_string(),
        })),
        WASM_DECISION_ABSTAIN => Ok(Decision::Abstain),
        other => Err(WasmtimeExecutorError::UnknownDecisionCode(other)),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use fc_manifest::{
        ComponentDecl, ComponentRole, ComponentSource, Manifest, Principal, MANIFEST_VERSION,
    };
    use fc_testing::{build_signed_envelope, StubSigner};

    // -----------------------------------------------------------------
    // Test helpers — a minimal manifest + wasmtime-verified Verification
    // -----------------------------------------------------------------

    fn test_issuer_principal() -> Principal {
        Principal::DidWeb("auth.example.com".into())
    }

    fn test_signer_principal() -> Principal {
        Principal::DidWeb("signer.example.com".into())
    }

    /// Compile a WAT-source component-model program into its binary
    /// component bytes via the `wat` crate. Component-model syntax is
    /// supported in `wat` 1.220+. Panics on parse failure — tests should
    /// never ship malformed WAT.
    fn compile_component(wat_src: &str) -> Vec<u8> {
        wat::parse_str(wat_src).expect("wat parse")
    }

    /// A component exporting `verify: func() -> u32` that returns
    /// `code`. Written as a component containing a core module that
    /// returns an `i32`, then lifted to the component-model `u32`.
    fn constant_verify_component(code: u32) -> Vec<u8> {
        let src = format!(
            r#"
            (component
              (core module $m
                (func (export "verify") (result i32)
                  i32.const {code}))
              (core instance $mi (instantiate $m))
              (func (export "verify") (result u32)
                (canon lift (core func $mi "verify")))
            )
            "#
        );
        compile_component(&src)
    }

    /// A component whose `verify` core function traps immediately via
    /// `unreachable`. Useful for exercising the trap-mapping branch of
    /// `run_verify`.
    fn trapping_verify_component() -> Vec<u8> {
        let src = r#"
            (component
              (core module $m
                (func (export "verify") (result i32)
                  unreachable))
              (core instance $mi (instantiate $m))
              (func (export "verify") (result u32)
                (canon lift (core func $mi "verify")))
            )
        "#;
        compile_component(src)
    }

    /// A component with no `verify` export at all — bytes are valid,
    /// export name is `not-verify`. Exercises MissingVerifyExport.
    fn no_verify_export_component() -> Vec<u8> {
        let src = r#"
            (component
              (core module $m
                (func (export "not-verify") (result i32)
                  i32.const 0))
              (core instance $mi (instantiate $m))
              (func (export "not-verify") (result u32)
                (canon lift (core func $mi "not-verify")))
            )
        "#;
        compile_component(src)
    }

    fn comp_decl(
        bytes: &[u8],
        name: &str,
        role: ComponentRole,
    ) -> ComponentDecl {
        let id = fc_artifact::component_id(bytes);
        ComponentDecl {
            id,
            name: name.into(),
            role,
            source: ComponentSource::Embedded,
            imports: Vec::new(),
            provides: Vec::new(),
            consumes: Vec::new(),
            config: BTreeMap::new(),
        }
    }

    fn manifest(components: Vec<ComponentDecl>) -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: test_issuer_principal(),
            issued: 1_800_000_000,
            not_before: None,
            expires: Some(1_800_003_600),
            nonce: None,
            components,
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
        }
    }

    fn setup_verification(
        m: Manifest,
        bag: BTreeMap<[u8; 32], Vec<u8>>,
    ) -> Verification {
        let signer = StubSigner::ed25519(test_signer_principal());
        let (envelope_bytes, _) = build_signed_envelope(&m, bag, &signer).expect("issue");
        let verifier = fc_verify::Verifier::builder()
            .trusted_signer(test_signer_principal())
            .now(1_800_000_100)
            .build()
            .unwrap();
        verifier.verify(&envelope_bytes).expect("verify")
    }

    // -----------------------------------------------------------------
    // end_to_end_verify_allow — the flagship happy-path test. Compiles
    // a WAT component that returns 0 (Allow), threads it through the
    // real fc-testing / fc-verify pipeline, and asserts the wasmtime
    // executor lifts the guest's u32 back into Decision::Allow.
    // -----------------------------------------------------------------

    #[test]
    fn end_to_end_verify_allow() {
        let bytes = constant_verify_component(WASM_DECISION_ALLOW);
        let decl = comp_decl(&bytes, "verify-allow", ComponentRole::Verify);
        let mut bag = BTreeMap::new();
        bag.insert(decl.id, bytes);
        let m = manifest(vec![decl.clone()]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let out = executor.execute(&ver).expect("execute");
        assert_eq!(out.decision, Decision::Allow);
        assert!(out.grants.is_empty());
        assert!(out.attributes.entries.is_empty());
        assert!(out.explanation.is_none());
    }

    #[test]
    fn end_to_end_verify_deny() {
        let bytes = constant_verify_component(WASM_DECISION_DENY);
        let decl = comp_decl(&bytes, "verify-deny", ComponentRole::Verify);
        let mut bag = BTreeMap::new();
        bag.insert(decl.id, bytes);
        let m = manifest(vec![decl.clone()]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let out = executor.execute(&ver).expect("execute");
        match out.decision {
            Decision::Deny(reason) => {
                assert_eq!(reason.code, WASM_DENY_CODE);
                assert_eq!(reason.message, WASM_DENY_MESSAGE);
            }
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    #[test]
    fn end_to_end_verify_abstain() {
        let bytes = constant_verify_component(WASM_DECISION_ABSTAIN);
        let decl = comp_decl(&bytes, "verify-abstain", ComponentRole::Verify);
        let mut bag = BTreeMap::new();
        bag.insert(decl.id, bytes);
        let m = manifest(vec![decl.clone()]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let out = executor.execute(&ver).expect("execute");
        assert_eq!(out.decision, Decision::Abstain);
    }

    // -----------------------------------------------------------------
    // Two verifies, both allow — aggregation should collapse to Allow.
    // -----------------------------------------------------------------

    #[test]
    fn two_verifies_all_allow() {
        // Distinct bytes so the two components get distinct SHA-256
        // ids. We do this by wrapping the same numeric result in
        // components that have different core-module payloads.
        let a_bytes = {
            let src = r#"
                (component
                  (core module $m
                    (func (export "verify") (result i32)
                      i32.const 0
                      drop
                      i32.const 0))
                  (core instance $mi (instantiate $m))
                  (func (export "verify") (result u32)
                    (canon lift (core func $mi "verify"))))
            "#;
            compile_component(src)
        };
        let b_bytes = constant_verify_component(WASM_DECISION_ALLOW);
        assert_ne!(
            a_bytes, b_bytes,
            "distinct component bytes required for distinct component ids"
        );
        let a_decl = comp_decl(&a_bytes, "a", ComponentRole::Verify);
        let b_decl = comp_decl(&b_bytes, "b", ComponentRole::Verify);
        let mut bag = BTreeMap::new();
        bag.insert(a_decl.id, a_bytes);
        bag.insert(b_decl.id, b_bytes);
        let m = manifest(vec![a_decl, b_decl]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let out = executor.execute(&ver).expect("execute");
        assert_eq!(out.decision, Decision::Allow);
    }

    // -----------------------------------------------------------------
    // Unsupported role — Produce / Authorize / Explain fail fast.
    // -----------------------------------------------------------------

    #[test]
    fn produce_role_rejected() {
        // Bytes don't matter for this branch — role validation runs
        // before instantiation.
        let bytes = b"any bytes will do".to_vec();
        let decl = comp_decl(&bytes, "producer", ComponentRole::Produce);
        let mut bag = BTreeMap::new();
        bag.insert(decl.id, bytes);
        let m = manifest(vec![decl]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let err = executor.execute(&ver).unwrap_err();
        match err {
            WasmtimeExecutorError::UnsupportedRole(name) => {
                assert_eq!(name, "producer");
            }
            other => panic!("expected UnsupportedRole, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // Missing verify export — component parses but has the wrong
    // export name. Exercises the MissingVerifyExport branch.
    // -----------------------------------------------------------------

    #[test]
    fn missing_verify_export_reported() {
        let bytes = no_verify_export_component();
        let decl = comp_decl(&bytes, "no-verify", ComponentRole::Verify);
        let mut bag = BTreeMap::new();
        bag.insert(decl.id, bytes);
        let m = manifest(vec![decl]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let err = executor.execute(&ver).unwrap_err();
        match err {
            WasmtimeExecutorError::MissingVerifyExport
            | WasmtimeExecutorError::VerifyExportBadSignature => {
                // Either is acceptable — the underlying wasmtime error
                // message determines which branch we take (see the
                // heuristic in `run_verify`). The scaffold cares only
                // that we return a non-generic error.
            }
            other => panic!("expected MissingVerifyExport / VerifyExportBadSignature, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // Trap — verify function traps on unreachable. Exercises the Trap
    // branch of run_verify.
    // -----------------------------------------------------------------

    #[test]
    fn verify_trap_surfaces_as_trap_variant() {
        let bytes = trapping_verify_component();
        let decl = comp_decl(&bytes, "trap", ComponentRole::Verify);
        let mut bag = BTreeMap::new();
        bag.insert(decl.id, bytes);
        let m = manifest(vec![decl]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let err = executor.execute(&ver).unwrap_err();
        assert!(
            matches!(err, WasmtimeExecutorError::Trap(_)),
            "expected Trap, got {err:?}",
        );
    }

    // -----------------------------------------------------------------
    // Malformed component bytes — parse error.
    // -----------------------------------------------------------------

    #[test]
    fn component_parse_error_reported() {
        let bytes = b"not a component".to_vec();
        let decl = comp_decl(&bytes, "junk", ComponentRole::Verify);
        let mut bag = BTreeMap::new();
        bag.insert(decl.id, bytes);
        let m = manifest(vec![decl]);
        let ver = setup_verification(m, bag);

        let executor = WasmtimeExecutor::new().expect("engine");
        let err = executor.execute(&ver).unwrap_err();
        assert!(
            matches!(err, WasmtimeExecutorError::ComponentParse(_)),
            "expected ComponentParse, got {err:?}",
        );
    }

    // -----------------------------------------------------------------
    // decision_from_wasm_code — the mapping is used by the executor
    // and by third-party guest authors, so it deserves its own tests.
    // -----------------------------------------------------------------

    #[test]
    fn decision_mapping_covers_known_codes() {
        assert_eq!(
            decision_from_wasm_code(WASM_DECISION_ALLOW).unwrap(),
            Decision::Allow
        );
        assert_eq!(
            decision_from_wasm_code(WASM_DECISION_ABSTAIN).unwrap(),
            Decision::Abstain
        );
        match decision_from_wasm_code(WASM_DECISION_DENY).unwrap() {
            Decision::Deny(r) => assert_eq!(r.code, WASM_DENY_CODE),
            other => panic!("deny expected, got {other:?}"),
        }
    }

    #[test]
    fn decision_mapping_rejects_unknown() {
        let err = decision_from_wasm_code(99).unwrap_err();
        match err {
            WasmtimeExecutorError::UnknownDecisionCode(c) => assert_eq!(c, 99),
            other => panic!("expected UnknownDecisionCode, got {other:?}"),
        }
    }
}
