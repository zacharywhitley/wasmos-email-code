//! FC-0029 §17 / §22 CLI subcommand tests.
//!
//! Exercises the durable-store round-trip:
//!
//!   1. Create a MemoryAuthorizationStore with one Waiting request
//!      (two Pending requirements). Serialise to a temp file.
//!   2. `fc request list --store <path>` — asserts the request
//!      appears in the output.
//!   3. `fc request list --store <path> --waiting` — same, with
//!      the filter (currently the only request state, but the
//!      shape is what matters).
//!   4. `fc respond --store <path> --request-id ... --requirement
//!      ... --value true` — mutates the store and rewrites it.
//!   5. Reload; verify the requirement is satisfied.
//!   6. Respond to the second requirement — verify state
//!      transitions to Allowed with a CapabilityReference.

use std::sync::Arc;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestState, Requirement, RequirementId,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_cli::{
    authz::{RequestListArgs, RespondArgs},
    ExitCode,
};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    use std::sync::atomic::{AtomicI64, Ordering};
    let c = Arc::new(AtomicI64::new(100));
    Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
}

fn requirement(id: &str, attr: &str) -> Requirement {
    Requirement {
        id: RequirementId::new(id),
        resolver_kind: "deterministic".into(),
        attribute: attr.into(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

fn seed_store_with_waiting_request(path: &std::path::Path) -> String {
    let concrete = MemoryAuthorizationStore::new();
    let store: Arc<dyn AuthorizationStore> = Arc::new(concrete.clone());
    let mut resolvers = ResolverRegistry::new();
    resolvers.register(Arc::new(DeterministicResolver::new()));
    let mgr = AuthorizationRequestManager::new(store, resolvers, ticking_clock());
    let (request_id, outcome) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0xEE; 32]),
            requirements: vec![requirement("R1", "human.confirmed"), requirement("R2", "creds")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));
    let bytes = concrete.to_bytes();
    std::fs::write(path, &bytes).expect("write seed store");
    request_id.as_str().to_string()
}

#[test]
fn request_list_surfaces_seeded_requests() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("authz.store");
    let id = seed_store_with_waiting_request(&store_path);

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let args = RequestListArgs {
        store: store_path,
        waiting: false,
        json: false,
    };
    let code = fc_cli::authz::run_list(&args, &mut stdout, &mut stderr);
    assert_eq!(code, ExitCode::Allow);
    let out = String::from_utf8(stdout).unwrap();
    assert!(
        out.contains(&id),
        "request list must include the seeded request id: {out}\nstderr: {}",
        String::from_utf8(stderr).unwrap()
    );
}

#[test]
fn request_list_waiting_filter_keeps_waiting_requests() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("authz.store");
    let id = seed_store_with_waiting_request(&store_path);

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let args = RequestListArgs {
        store: store_path,
        waiting: true,
        json: false,
    };
    let code = fc_cli::authz::run_list(&args, &mut stdout, &mut stderr);
    assert_eq!(code, ExitCode::Allow);
    let out = String::from_utf8(stdout).unwrap();
    assert!(
        out.contains(&id),
        "waiting filter must keep a Waiting request: {out}"
    );
}

#[test]
fn respond_records_satisfied_value_and_terminalises_when_all_satisfied() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("authz.store");
    let request_id = seed_store_with_waiting_request(&store_path);

    // Respond to R1 — one requirement still Pending, so state stays Waiting.
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = fc_cli::authz::run_respond(
        &RespondArgs {
            store: store_path.clone(),
            request_id: request_id.clone(),
            requirement: "R1".into(),
            value: "true".into(),
            resolver_kind: "cli".into(),
            response_id: Some("resp-1".into()),
            now: 500,
        },
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(
        code,
        ExitCode::Allow,
        "respond R1 must succeed; stderr={}",
        String::from_utf8(stderr).unwrap()
    );
    // Reload and check state.
    let bytes = std::fs::read(&store_path).unwrap();
    let store = MemoryAuthorizationStore::from_bytes(&bytes).unwrap();
    let snap = store
        .get(&fc_authz_request::RequestId::new(request_id.clone()))
        .unwrap();
    assert_eq!(snap.state, RequestState::Waiting);
    assert!(snap.requirements[0].satisfied.is_some());
    assert!(snap.requirements[1].satisfied.is_none());

    // Respond to R2 — all satisfied → Allowed.
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = fc_cli::authz::run_respond(
        &RespondArgs {
            store: store_path.clone(),
            request_id: request_id.clone(),
            requirement: "R2".into(),
            value: "string:signed".into(),
            resolver_kind: "cli".into(),
            response_id: Some("resp-2".into()),
            now: 501,
        },
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, ExitCode::Allow);

    let bytes = std::fs::read(&store_path).unwrap();
    let store = MemoryAuthorizationStore::from_bytes(&bytes).unwrap();
    let snap = store
        .get(&fc_authz_request::RequestId::new(request_id))
        .unwrap();
    assert_eq!(
        snap.state,
        RequestState::Allowed,
        "all requirements satisfied → Allowed"
    );
    assert!(matches!(snap.outcome, Some(AuthorizationOutcome::Allowed(_))));
}

#[test]
fn respond_rejects_unrecognised_value_shape() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("authz.store");
    let request_id = seed_store_with_waiting_request(&store_path);

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = fc_cli::authz::run_respond(
        &RespondArgs {
            store: store_path,
            request_id,
            requirement: "R1".into(),
            value: "42".into(), // no prefix, not a bool — rejected.
            resolver_kind: "cli".into(),
            response_id: None,
            now: 500,
        },
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, ExitCode::Config);
    let err = String::from_utf8(stderr).unwrap();
    assert!(
        err.contains("unrecognised value shape"),
        "stderr must name the parse error: {err}"
    );
}
