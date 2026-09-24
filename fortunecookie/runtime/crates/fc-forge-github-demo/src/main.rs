//! FC-0029 impl-plan §6 Phase 7 — the "first substantial
//! consumer" demo. A GitHub-style workflow that gates a merge on a
//! human confirmation, exercising the FC-0029 prepared-action
//! pattern end-to-end at the Rust API level:
//!
//!   1. The agent declares its intent — `merge(repo, pr_number)`
//!      — as a canonical [`Operation`] and derives the
//!      [`OperationHash`] that binds every downstream capability.
//!   2. It calls `authorize(op)` on the manager. Policy says
//!      cross-repo merges need a human confirmation; the manager
//!      returns [`AuthorizationOutcome::Waiting`] with a
//!      requirement addressed to the reviewer.
//!   3. The reviewer responds through the deterministic test
//!      resolver (in a real deployment this is the `human`
//!      resolver from FC-0030). The manager reevaluates, mints a
//!      hash-bound [`CapabilityReference`], and returns
//!      [`AuthorizationOutcome::Allowed`].
//!   4. The agent invokes `merge` with the capability, which
//!      `fc-authz-cap::verify_binding_with_scope` gates on the
//!      original operation hash. Attempting the merge with a
//!      capability for a DIFFERENT operation fails cleanly with
//!      [`fc_authz_cap::CapabilityError::HashMismatch`].
//!
//! The demo prints its progress as it goes so an operator running
//! `cargo run --bin fc-forge-github-demo` sees the FC-0029
//! architecture play out step by step.
//!
//! # Scope
//!
//! - Rust-level demonstration only. A wasm component that
//!   exports `fortunecookie:core/verify` and emits `wait{reqs}`
//!   would be the wasm-native version — that's a follow-on arc
//!   under FC-0028 / FC-0029 §54.
//! - Uses the FC-0029 `DeterministicResolver` from
//!   `fc-resolver-test` as the human stand-in. A real deployment
//!   routes the human requirement through `fc-resolver-human` +
//!   `fc-cli-daemon`.
//! - No GitHub API calls. The `merge` closure is a two-line
//!   sanity check that logs the action; the demo's point is the
//!   FC-0029 workflow, not the git integration.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use fc_authz_cap::verify_binding;
use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput, CapabilityPolicy};
use fc_authz_request::{
    AuthorizationOutcome, Operation, Requirement, RequirementId, RequestId, SatisfiedValue,
    Scope, UseCount,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let c = Arc::new(AtomicI64::new(1_700_000_000));
    Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
}

fn main() {
    println!("── fc-forge-github-demo — FC-0029 §54 prepared-action walk-through ──\n");

    // ─── 1. Prepared action ──────────────────────────────────
    let op = Operation {
        interface: "github:git/repository@1.0.0".into(),
        method: "merge".into(),
        resource: Some("upstream:bytecodealliance/wasm-tools".into()),
        arguments: b"pull-request:1234".to_vec(),
    };
    let op_hash = fc_authz_cap::derive_operation_hash(&op);
    println!(
        "1. Prepared merge({}, pr=1234) → operation_hash = {}",
        op.resource.as_deref().unwrap_or("?"),
        hex(&op_hash.0),
    );

    // ─── 2. Wire manager + policy ────────────────────────────
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mut resolvers = ResolverRegistry::new();
    let human_resolver = Arc::new(DeterministicResolver::new());
    resolvers.register(human_resolver.clone());
    let now = ticking_clock();
    let mgr = AuthorizationRequestManager::new(store, resolvers, Arc::clone(&now));

    // The policy: 'upstream' merges need a human confirmation.
    // In production this comes from a Rego bundle via
    // fc-opa-bridge or from a security-model IssuanceRule; the
    // demo hard-codes it.
    let human_confirmed = Requirement {
        id: RequirementId::new("R-human"),
        resolver_kind: "deterministic".into(),
        attribute: "reviewer.confirmed".into(),
        details: Some(format!("approve merge {}", op.resource.as_deref().unwrap_or(""))),
        satisfied: None,
        provenance: None,
        target_principal: Some("user:zach".into()),
    };

    // ─── 3. Authorize — expect Waiting ───────────────────────
    let policy = CapabilityPolicy {
        policy_version: 1,
        scope: Scope::OneShot,
        use_count: UseCount::OneShot,
        expires_at: None,
    };
    let (request_id, outcome) = mgr
        .authorize(AuthorizeInput {
            operation_hash: op_hash.clone(),
            requirements: vec![human_confirmed.clone()],
            audit_context: None,
            capability_policy: Some(policy),
        })
        .expect("authorize");
    print_waiting_outcome(&request_id, &outcome);

    // ─── 4. Reviewer responds ────────────────────────────────
    println!("3. Reviewer (user:zach) confirms via `fc respond`.");
    let outcome = mgr
        .submit_fact(
            &request_id,
            &human_confirmed.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact");
    let cap_ref = match outcome {
        AuthorizationOutcome::Allowed(c) => c,
        other => panic!("expected Allowed after human confirmation, got {other:?}"),
    };
    println!(
        "4. Manager terminalised: capability_id = {}, policy_version = {}",
        cap_ref.id, cap_ref.policy_version,
    );

    // ─── 5. Invoke merge with the capability ─────────────────
    // verify_binding gates on hash + expiry + policy version;
    // §30 hash-binding is the invariant this demo showcases.
    match verify_binding(&cap_ref, &op, (now)(), cap_ref.policy_version) {
        Ok(()) => println!("5. verify_binding: OK — merge proceeds"),
        Err(e) => panic!("verify_binding failed unexpectedly: {e}"),
    }

    // ─── 6. Prove the capability is bound to THIS operation ──
    // Swap the operation to a DIFFERENT PR; the capability MUST
    // refuse. This is the FC-0029 §30 hash-binding guarantee.
    let evil_op = Operation {
        interface: op.interface.clone(),
        method: op.method.clone(),
        resource: op.resource.clone(),
        arguments: b"pull-request:9999".to_vec(),
    };
    match verify_binding(&cap_ref, &evil_op, (now)(), cap_ref.policy_version) {
        Ok(()) => panic!(
            "capability accepted a DIFFERENT operation — FC-0029 §30 hash-binding \
             invariant violated"
        ),
        Err(e) => println!(
            "6. Swapped PR to #9999 — capability rejected: {e} \
             (§30 hash-binding invariant holds)"
        ),
    }

    println!("\n── Demo complete ──");
}

fn print_waiting_outcome(request_id: &RequestId, outcome: &AuthorizationOutcome) {
    match outcome {
        AuthorizationOutcome::Waiting(ws) => {
            println!(
                "2. Manager returned Waiting on request {}: {} requirement(s)",
                request_id.as_str(),
                ws.requirements.len(),
            );
            for req in &ws.requirements {
                println!(
                    "     • R{{{}}}: resolver_kind={} attribute={} target={:?}",
                    req.id.as_str(),
                    req.resolver_kind,
                    req.attribute,
                    req.target_principal.as_deref(),
                );
            }
        }
        other => panic!(
            "expected Waiting on a policy that requires human confirmation, got {other:?}"
        ),
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}
