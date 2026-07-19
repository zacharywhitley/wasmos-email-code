//! Deterministic fixture generator for the FC-0023 conformance corpus.
//!
//! Emits 24 (`.fc`, `.expected.toml`) pairs across seven categories:
//! `delegation/`, `delegation_failures/`, `timing/`, and the four Phase 6
//! role families (`phase6_produce/`, `phase6_explain/`,
//! `phase6_delegate/`, `phase6_authorize/`). Every envelope is signed
//! with fixed Ed25519 seeds and fixed timestamps so re-runs produce
//! byte-identical output.
//!
//! Usage: `cargo run -p fc-conformance --bin gen_delegation_phase6 --
//!         <fixtures-root>`
//!
//! When invoked without an argument, defaults to
//! `spec/conformance/fixtures` relative to the current working directory.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use fc_context::{AttributeValue, Explanation, ExplanationDetail, Severity};
use fc_issuer::{delegation_record_from_parent, issue, issue_delegate};
use fc_manifest::{ComponentRole, DelegationRecord, Principal};
use fc_signer_software::Ed25519Signer;
use fc_testing::{
    synthetic_id, DelegationResult, GuestPrincipal, InterfaceIdSpec, ManifestBuilder,
    Phase6GuestBuilder, RequestedGrantSpec, WasmFixture,
};

// ─── Shared constants ────────────────────────────────────────────────

/// Default `issued` timestamp for all non-timing fixtures.
const ISSUED: i64 = 1_700_000_000;

/// Default `expires` timestamp for all non-timing fixtures.
const EXPIRES: i64 = 1_800_000_000;

// ─── Category byte assignments (SHARED conventions) ────────────────

const CAT_DELEGATION: u8 = 0x04;
const CAT_TIMING: u8 = 0x05;
const CAT_PHASE6_PRODUCE: u8 = 0x06;
const CAT_PHASE6_EXPLAIN: u8 = 0x07;
const CAT_PHASE6_DELEGATE: u8 = 0x08;
const CAT_PHASE6_AUTHORIZE: u8 = 0x09;

/// Build a 32-byte Ed25519 seed for `(category, level)`. The first
/// two bytes are `0xFC || category`; the third is the level index so a
/// chain fixture can hand out a distinct seed per envelope; the
/// remaining 29 bytes are zero.
fn seed_for(category: u8, level: u8) -> [u8; 32] {
    let mut seed = [0u8; 32];
    seed[0] = 0xFC;
    seed[1] = category;
    seed[2] = level;
    seed
}

/// Convenience: a `did:web` principal named `<label>.example.com`.
fn didweb(label: &str) -> Principal {
    Principal::did_web(format!("{label}.example.com"))
}

// ─── File writer ───────────────────────────────────────────────────

/// Write the `(name.fc, name.expected.toml)` pair into `dir`.
fn write_pair(
    dir: &Path,
    name: &str,
    envelope: &[u8],
    expected_toml: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(dir)?;
    let fc_path = dir.join(format!("{name}.fc"));
    let toml_path = dir.join(format!("{name}.expected.toml"));
    fs::write(&fc_path, envelope)?;
    fs::write(&toml_path, expected_toml)?;
    println!(
        "wrote {} ({} bytes) + {}",
        fc_path.display(),
        envelope.len(),
        toml_path.file_name().unwrap().to_string_lossy(),
    );
    Ok(())
}

// ─── Expected-TOML rendering ──────────────────────────────────────

/// Case A: verification succeeded to a decision.
fn ok_toml(decision: &str, trusted: u32, verified: u32) -> String {
    format!(
        "[verification]\n\
         decision = \"{decision}\"\n\
         trusted_signature_count = {trusted}\n\
         verified_signature_count = {verified}\n"
    )
}

/// Case B: verification failed before execution. `kind` matches an
/// `fc_verify::VerifierError` variant name (see FC-0023 § Expected-error
/// taxonomy). `reason` renders alongside for operator readability.
fn err_toml(kind: &str, reason: &str) -> String {
    format!(
        "[error]\n\
         kind = \"{kind}\"\n\
         reason = \"{reason}\"\n"
    )
}

/// Render a `[[produced_attributes]]` block for the Phase 6 produce
/// success path. `kind`/`value` follow the FC-0023 §schema.
fn produced_attribute_block(key: &str, kind: &str, value: &str) -> String {
    format!(
        "\n[[produced_attributes]]\n\
         key = \"{key}\"\n\
         kind = \"{kind}\"\n\
         value = {value}\n"
    )
}

/// Render a `[[explanations]]` block. Severity is always `info` for the
/// advisory failure path.
fn explanation_block(summary: &str, severity: &str) -> String {
    format!(
        "\n[[explanations]]\n\
         summary = \"{summary}\"\n\
         severity = \"{severity}\"\n"
    )
}

/// Render a `[[delegations]]` block whose only field is the
/// permitted-signers list, matching the FC-0023 schema.
fn delegation_block(permitted_signers: &[String]) -> String {
    let list: Vec<String> =
        permitted_signers.iter().map(|s| format!("\"{s}\"")).collect();
    format!(
        "\n[[delegations]]\n\
         permitted_signers = [{}]\n",
        list.join(", ")
    )
}

/// Render a `[[grants]]` block plus one nested constraint. `interface`
/// is the FC-0011 canonical `namespace:package/interface@version`.
fn grant_block(
    interface: &str,
    resource: Option<&str>,
    operations: &[&str],
) -> String {
    let ops: Vec<String> = operations.iter().map(|o| format!("\"{o}\"")).collect();
    let mut out = String::from("\n[[grants]]\n");
    out.push_str(&format!("interface = \"{interface}\"\n"));
    if let Some(r) = resource {
        out.push_str(&format!("resource = \"{r}\"\n"));
    }
    out.push_str(&format!("operations = [{}]\n", ops.join(", ")));
    out
}

// ─── Cached "allow" verify component ──────────────────────────────

/// Build a byte-deterministic Phase 6 verify guest that returns
/// `Decision::Allow`. Reused by every fixture that expects
/// `decision = "Allow"` — otherwise the aggregate would be `Abstain`
/// per `fc_context::aggregate_decision(&[])`.
fn allow_component() -> Vec<u8> {
    WasmFixture::allow()
        .expect("WasmFixture::allow is infallible for pinned wat/wit-component")
        .bytes
}

/// Build a `ManifestBuilder` pre-populated with the "allow" verify
/// component so the aggregate decision is `Allow` when execution runs.
fn base_builder_with_allow(
    issuer: Principal,
    allow_bytes: &[u8],
) -> ManifestBuilder {
    ManifestBuilder::new(issuer)
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.to_vec())
        .verify_order(vec!["allow".into()])
}

/// Bag helper: one entry keyed by SHA-256 of `bytes`.
fn bag_of(bytes: Vec<u8>) -> BTreeMap<[u8; 32], Vec<u8>> {
    let mut bag = BTreeMap::new();
    bag.insert(fc_artifact::component_id(&bytes), bytes);
    bag
}

/// Bag helper: several `(bytes)` entries, each SHA-256-keyed.
fn bag_of_many(items: Vec<Vec<u8>>) -> BTreeMap<[u8; 32], Vec<u8>> {
    let mut bag = BTreeMap::new();
    for b in items {
        bag.insert(fc_artifact::component_id(&b), b);
    }
    bag
}

// ─── Delegation happy-path fixtures ───────────────────────────────

/// Emit `delegation/depth-1.fc`, `delegation/depth-3.fc`,
/// `delegation/at-max-limit.fc`.
///
/// Each fixture is the LEAF envelope of a chain rooted at
/// `delegation-0.example.com` (seed `[0xFC, 0x04, 0, ..., 0]`); the
/// runner is expected to regenerate parents from the same seed
/// convention when it needs them (see FC-0023 § Ancestor resolution).
fn write_delegation(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root.join("delegation");
    let allow_bytes = allow_component();

    // depth-1 and depth-3 use straight ascending seeds; `at-max-limit`
    // rides on top of the runner's DEFAULT_MAX_DELEGATION_DEPTH = 8
    // (fc_verify::DEFAULT_MAX_DELEGATION_DEPTH).
    for (name, target_depth) in
        [("depth-1", 1u8), ("depth-3", 3u8), ("at-max-limit", 8u8)]
    {
        let envelope = build_delegation_chain_leaf(&allow_bytes, target_depth)?;
        let toml = ok_toml("Allow", 1, 0);
        write_pair(&dir, name, &envelope, &toml)?;
    }
    Ok(())
}

/// Build a leaf envelope at `target_depth` (root = depth 0, first
/// delegate = depth 1, …).  Every level embeds the same "allow"
/// verify component so the runner sees `decision = "Allow"` on the
/// leaf.
fn build_delegation_chain_leaf(
    allow_bytes: &[u8],
    target_depth: u8,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    assert!(target_depth >= 1, "chain depth >=1 for a delegate leaf");

    // ── Root (level 0) ─────────────────────────────────────────
    let root_principal = didweb("delegation-0");
    let root_signer =
        Ed25519Signer::from_seed(seed_for(CAT_DELEGATION, 0), root_principal.clone());
    let root_manifest = base_builder_with_allow(root_principal, allow_bytes).build();
    let mut current_envelope =
        issue(&root_manifest, &bag_of(allow_bytes.to_vec()), &root_signer)?;

    // ── Delegates (levels 1..=target_depth) ────────────────────
    for level in 1..=target_depth {
        let principal = didweb(&format!("delegation-{level}"));
        let signer = Ed25519Signer::from_seed(seed_for(CAT_DELEGATION, level), principal.clone());
        let delegation = delegation_record_from_parent(&current_envelope)?;
        let mut manifest =
            base_builder_with_allow(principal, allow_bytes).build();
        manifest.delegation = Some(delegation);
        current_envelope = issue_delegate(
            &current_envelope,
            &manifest,
            &bag_of(allow_bytes.to_vec()),
            &signer,
        )?;
    }
    Ok(current_envelope)
}

// ─── Delegation failure fixtures ──────────────────────────────────

fn write_delegation_failures(
    root: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root.join("delegation_failures");
    let allow_bytes = allow_component();

    // max-depth-exceeded: chain length one deeper than
    // fc_verify::DEFAULT_MAX_DELEGATION_DEPTH (= 8).
    let env = build_delegation_chain_leaf(&allow_bytes, 9)?;
    write_pair(
        &dir,
        "max-depth-exceeded",
        &env,
        &err_toml(
            "MaxDepthExceeded",
            "delegation chain exceeds configured maximum depth",
        ),
    )?;

    // untrusted-parent: A depth-1 leaf whose parent is signed by a
    // principal the fixture-runner trust store deliberately does not
    // include (`untrusted-parent.example.com`).
    let untrusted_parent_principal = didweb("untrusted-parent");
    let untrusted_parent_signer = Ed25519Signer::from_seed(
        seed_for(CAT_DELEGATION, 100),
        untrusted_parent_principal.clone(),
    );
    let untrusted_parent_manifest =
        base_builder_with_allow(untrusted_parent_principal, &allow_bytes).build();
    let untrusted_parent_envelope = issue(
        &untrusted_parent_manifest,
        &bag_of(allow_bytes.clone()),
        &untrusted_parent_signer,
    )?;
    let child_principal = didweb("delegation-1");
    let child_signer =
        Ed25519Signer::from_seed(seed_for(CAT_DELEGATION, 1), child_principal.clone());
    let delegation = delegation_record_from_parent(&untrusted_parent_envelope)?;
    let mut child_manifest =
        base_builder_with_allow(child_principal, &allow_bytes).build();
    child_manifest.delegation = Some(delegation);
    let untrusted_env = issue_delegate(
        &untrusted_parent_envelope,
        &child_manifest,
        &bag_of(allow_bytes.clone()),
        &child_signer,
    )?;
    write_pair(
        &dir,
        "untrusted-parent",
        &untrusted_env,
        &err_toml(
            "UntrustedDelegationParent",
            "parent envelope signer principal not in trust store",
        ),
    )?;

    // parent-expired: A depth-1 leaf whose parent's `expires` is in
    // the past (`1_000_000_000`) even though the leaf's window is
    // still open.
    let expired_parent_principal = didweb("delegation-0");
    let expired_parent_signer = Ed25519Signer::from_seed(
        seed_for(CAT_DELEGATION, 0),
        expired_parent_principal.clone(),
    );
    let expired_parent_manifest = ManifestBuilder::new(expired_parent_principal)
        .issued(ISSUED)
        .expires(1_000_000_000)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let expired_parent_envelope = issue(
        &expired_parent_manifest,
        &bag_of(allow_bytes.clone()),
        &expired_parent_signer,
    )?;
    let child_principal = didweb("delegation-1");
    let child_signer =
        Ed25519Signer::from_seed(seed_for(CAT_DELEGATION, 1), child_principal.clone());
    let delegation = delegation_record_from_parent(&expired_parent_envelope)?;
    // The child's own manifest CANNOT set expires later than the
    // parent's (FC-0007 § Delegation timing forbids widening), so
    // match the parent's expires here — the runner still trips the
    // `ParentExpired` variant on the ancestor walk.
    let mut child_manifest = ManifestBuilder::new(child_principal)
        .issued(ISSUED)
        .expires(1_000_000_000)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    child_manifest.delegation = Some(delegation);
    let expired_env = issue_delegate(
        &expired_parent_envelope,
        &child_manifest,
        &bag_of(allow_bytes.clone()),
        &child_signer,
    )?;
    write_pair(
        &dir,
        "parent-expired",
        &expired_env,
        &err_toml("ParentExpired", "parent envelope has already expired"),
    )?;

    // parent-revoked: A depth-1 leaf whose parent carries a `kid`
    // value the fixture runner's revocation set lists.
    let revoked_parent_principal = didweb("delegation-0");
    let revoked_parent_signer = Ed25519Signer::from_seed(
        seed_for(CAT_DELEGATION, 0),
        revoked_parent_principal.clone(),
    )
    .with_kid(b"revoked-parent-kid".to_vec());
    let revoked_parent_manifest =
        base_builder_with_allow(revoked_parent_principal, &allow_bytes).build();
    let revoked_parent_envelope = issue(
        &revoked_parent_manifest,
        &bag_of(allow_bytes.clone()),
        &revoked_parent_signer,
    )?;
    let child_principal = didweb("delegation-1");
    let child_signer =
        Ed25519Signer::from_seed(seed_for(CAT_DELEGATION, 1), child_principal.clone());
    let delegation = delegation_record_from_parent(&revoked_parent_envelope)?;
    let mut child_manifest =
        base_builder_with_allow(child_principal, &allow_bytes).build();
    child_manifest.delegation = Some(delegation);
    let revoked_env = issue_delegate(
        &revoked_parent_envelope,
        &child_manifest,
        &bag_of(allow_bytes.clone()),
        &child_signer,
    )?;
    write_pair(
        &dir,
        "parent-revoked",
        &revoked_env,
        &err_toml(
            "RevokedParent",
            "parent envelope kid appears in trust store revocation set",
        ),
    )?;

    // chain-hash-mismatch: child's delegation.parent points at a
    // synthetic id that does NOT match the real parent envelope's
    // cookie id. Structurally we sign the child via `issue()` (not
    // `issue_delegate()`) because the latter refuses this mismatch at
    // sign time.
    let child_principal = didweb("chain-hash-mismatch");
    let child_signer = Ed25519Signer::from_seed(
        seed_for(CAT_DELEGATION, 200),
        child_principal.clone(),
    );
    let mut child_manifest =
        base_builder_with_allow(child_principal, &allow_bytes).build();
    child_manifest.delegation = Some(DelegationRecord {
        parent: synthetic_id(b"chain-hash-mismatch-bogus-parent"),
        via: vec![],
        depth: Some(1),
    });
    let mismatch_env = issue(
        &child_manifest,
        &bag_of(allow_bytes.clone()),
        &child_signer,
    )?;
    write_pair(
        &dir,
        "chain-hash-mismatch",
        &mismatch_env,
        &err_toml(
            "ChainHashMismatch",
            "declared delegation.parent does not match resolved parent cookie id",
        ),
    )?;

    Ok(())
}

// ─── Timing fixtures ──────────────────────────────────────────────

fn write_timing(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root.join("timing");
    let allow_bytes = allow_component();

    let principal = didweb("timing");
    let signer =
        Ed25519Signer::from_seed(seed_for(CAT_TIMING, 0), principal.clone());

    // expired: expires strictly in the past relative to fixture-now
    // (= 1_800_000_000). Runner trips VerifierError::Expired.
    let expired_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(1_000_000_000)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let expired_env = issue(
        &expired_manifest,
        &bag_of(allow_bytes.clone()),
        &signer,
    )?;
    write_pair(
        &dir,
        "expired",
        &expired_env,
        &err_toml("Expired", "envelope expires strictly before fixture-now"),
    )?;

    // not-yet-valid: not-before strictly after fixture-now.
    let nyv_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .not_before(1_900_000_000)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let nyv_env = issue(
        &nyv_manifest,
        &bag_of(allow_bytes.clone()),
        &signer,
    )?;
    write_pair(
        &dir,
        "not-yet-valid",
        &nyv_env,
        &err_toml("NotYetValid", "envelope not-before strictly after fixture-now"),
    )?;

    // in-window: expires > fixture-now (= 1_800_000_000). Bumping the
    // clamp two hundred seconds past fixture-now keeps the envelope
    // inside the acceptance window.
    let in_window_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(1_800_000_500)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let in_window_env = issue(
        &in_window_manifest,
        &bag_of(allow_bytes.clone()),
        &signer,
    )?;
    write_pair(
        &dir,
        "in-window",
        &in_window_env,
        &ok_toml("Allow", 1, 0),
    )?;

    // no-timing: neither `expires` nor `not_before`. FC-0003 leaves
    // both optional; verifier defaults to "unbounded".
    let no_timing_manifest = ManifestBuilder::new(principal)
        .issued(ISSUED)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let no_timing_env = issue(
        &no_timing_manifest,
        &bag_of(allow_bytes.clone()),
        &signer,
    )?;
    write_pair(
        &dir,
        "no-timing",
        &no_timing_env,
        &ok_toml("Allow", 1, 0),
    )?;

    Ok(())
}

// ─── Phase 6 produce fixtures ─────────────────────────────────────

fn write_phase6_produce(
    root: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root.join("phase6_produce");
    let allow_bytes = allow_component();

    let principal = didweb("phase6-produce");
    let signer = Ed25519Signer::from_seed(
        seed_for(CAT_PHASE6_PRODUCE, 0),
        principal.clone(),
    );

    // ok-attributes: produce guest returns
    //   Ok(vec![Attribute { key: "produce.probe", value: Boolean(true) }]).
    let produce_ok_bytes = Phase6GuestBuilder::produce(&[(
        "produce.probe",
        AttributeValue::Boolean(true),
    )])?;
    let ok_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "produce",
            ComponentRole::Produce,
            produce_ok_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let ok_env = issue(
        &ok_manifest,
        &bag_of_many(vec![allow_bytes.clone(), produce_ok_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&produced_attribute_block(
        "produce.probe",
        "boolean",
        "true",
    ));
    write_pair(&dir, "ok-attributes", &ok_env, &toml)?;

    // err-advisory: produce guest returns Err(explanation). Advisory —
    // decision stays Allow, but an explanation lands in outputs.
    let advisory_summary = "produce guest advisory failure";
    let produce_err_bytes = Phase6GuestBuilder::produce_err(Explanation {
        summary: advisory_summary.into(),
        details: vec![],
    })?;
    let err_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "produce",
            ComponentRole::Produce,
            produce_err_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let err_env = issue(
        &err_manifest,
        &bag_of_many(vec![allow_bytes.clone(), produce_err_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&explanation_block(advisory_summary, "info"));
    write_pair(&dir, "err-advisory", &err_env, &toml)?;

    // no-op: no produce component in the manifest. Expected
    // produced_attributes = [] (absent), decision = Allow.
    let no_op_manifest = ManifestBuilder::new(principal)
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let no_op_env = issue(
        &no_op_manifest,
        &bag_of(allow_bytes),
        &signer,
    )?;
    write_pair(&dir, "no-op", &no_op_env, &ok_toml("Allow", 1, 0))?;

    Ok(())
}

// ─── Phase 6 explain fixtures ─────────────────────────────────────

fn write_phase6_explain(
    root: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root.join("phase6_explain");
    let allow_bytes = allow_component();

    let principal = didweb("phase6-explain");
    let signer = Ed25519Signer::from_seed(
        seed_for(CAT_PHASE6_EXPLAIN, 0),
        principal.clone(),
    );

    // ok: explain guest returns Ok(Explanation { summary: "ok explanation" }).
    let ok_summary = "ok explanation";
    let explain_ok_bytes = Phase6GuestBuilder::explain_ok(ok_summary, None)?;
    let ok_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "explain",
            ComponentRole::Explain,
            explain_ok_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let ok_env = issue(
        &ok_manifest,
        &bag_of_many(vec![allow_bytes.clone(), explain_ok_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&explanation_block(ok_summary, "info"));
    write_pair(&dir, "ok", &ok_env, &toml)?;

    // err-advisory: explain guest returns Err(explanation).
    let advisory_summary = "explain guest advisory failure";
    let explain_err_bytes = Phase6GuestBuilder::explain_err(Explanation {
        summary: advisory_summary.into(),
        details: vec![ExplanationDetail {
            component: "explain".into(),
            severity: Severity::Info,
            message: "advisory".into(),
        }],
    })?;
    let err_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "explain",
            ComponentRole::Explain,
            explain_err_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let err_env = issue(
        &err_manifest,
        &bag_of_many(vec![allow_bytes.clone(), explain_err_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&explanation_block(advisory_summary, "info"));
    write_pair(&dir, "err-advisory", &err_env, &toml)?;

    // no-op: no explain component in the manifest.
    let no_op_manifest = ManifestBuilder::new(principal)
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let no_op_env = issue(
        &no_op_manifest,
        &bag_of(allow_bytes),
        &signer,
    )?;
    write_pair(&dir, "no-op", &no_op_env, &ok_toml("Allow", 1, 0))?;

    Ok(())
}

// ─── Phase 6 delegate fixtures ────────────────────────────────────

fn write_phase6_delegate(
    root: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root.join("phase6_delegate");
    let allow_bytes = allow_component();

    let principal = didweb("phase6-delegate");
    let signer = Ed25519Signer::from_seed(
        seed_for(CAT_PHASE6_DELEGATE, 0),
        principal.clone(),
    );

    // ok: delegate guest returns Ok(DelegationResult { … }).
    let allowed_signer_str = "did:web:allowed.example.com";
    let delegate_ok_bytes = Phase6GuestBuilder::delegate_ok(DelegationResult {
        permitted_signers: vec![GuestPrincipal::DidWeb(
            "allowed.example.com".to_string(),
        )],
        permitted_constraint_additions: vec![],
        permitted_depth: 0,
        permitted_scope_hints: vec![],
        additional_components: vec![],
        config_overrides: vec![],
        expires_at: None,
    })?;
    let ok_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "delegate",
            ComponentRole::Delegate,
            delegate_ok_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let ok_env = issue(
        &ok_manifest,
        &bag_of_many(vec![allow_bytes.clone(), delegate_ok_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&delegation_block(&[allowed_signer_str.to_string()]));
    write_pair(&dir, "ok", &ok_env, &toml)?;

    // err-advisory: delegate guest returns Err(explanation).
    let advisory_summary = "delegate guest advisory failure";
    let delegate_err_bytes = Phase6GuestBuilder::delegate_err(Explanation {
        summary: advisory_summary.into(),
        details: vec![],
    })?;
    let err_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "delegate",
            ComponentRole::Delegate,
            delegate_err_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let err_env = issue(
        &err_manifest,
        &bag_of_many(vec![allow_bytes.clone(), delegate_err_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&explanation_block(advisory_summary, "info"));
    write_pair(&dir, "err-advisory", &err_env, &toml)?;

    // no-op: no delegate component in the manifest.
    let no_op_manifest = ManifestBuilder::new(principal)
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let no_op_env = issue(
        &no_op_manifest,
        &bag_of(allow_bytes),
        &signer,
    )?;
    write_pair(&dir, "no-op", &no_op_env, &ok_toml("Allow", 1, 0))?;

    Ok(())
}

// ─── Phase 6 authorize fixtures ───────────────────────────────────

fn write_phase6_authorize(
    root: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = root.join("phase6_authorize");
    let allow_bytes = allow_component();

    let principal = didweb("phase6-authorize");
    let signer = Ed25519Signer::from_seed(
        seed_for(CAT_PHASE6_AUTHORIZE, 0),
        principal.clone(),
    );

    // grant-emit: authorize guest emits Ok(vec![RequestedGrant { … }]).
    let iface = InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.3");
    // Component id here is only load-bearing for the runtime's length
    // guard; use the "allow" verify component's id so the fixture is
    // internally consistent.
    let component_id = fc_artifact::component_id(&allow_bytes);
    let authorize_ok_bytes = Phase6GuestBuilder::authorize_ok(&[RequestedGrantSpec {
        component_id,
        interface: iface,
        resource: None,
        operations: vec!["read".to_string()],
        constraints: vec![],
        expires_at: None,
    }])?;
    let ok_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "authorize",
            ComponentRole::Authorize,
            authorize_ok_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let ok_env = issue(
        &ok_manifest,
        &bag_of_many(vec![allow_bytes.clone(), authorize_ok_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&grant_block(
        "wasi:filesystem/types@0.2.3",
        None,
        &["read"],
    ));
    write_pair(&dir, "grant-emit", &ok_env, &toml)?;

    // deny-advisory: authorize guest emits Err(explanation).
    let advisory_summary = "authorize guest deny";
    let authorize_deny_bytes =
        Phase6GuestBuilder::authorize_deny(Explanation {
            summary: advisory_summary.into(),
            details: vec![],
        })?;
    let deny_manifest = ManifestBuilder::new(principal.clone())
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .embed(
            "authorize",
            ComponentRole::Authorize,
            authorize_deny_bytes.clone(),
        )
        .verify_order(vec!["allow".into()])
        .build();
    let deny_env = issue(
        &deny_manifest,
        &bag_of_many(vec![allow_bytes.clone(), authorize_deny_bytes]),
        &signer,
    )?;
    let mut toml = ok_toml("Allow", 1, 0);
    toml.push_str(&explanation_block(advisory_summary, "info"));
    write_pair(&dir, "deny-advisory", &deny_env, &toml)?;

    // no-op: no authorize component in the manifest.
    let no_op_manifest = ManifestBuilder::new(principal)
        .issued(ISSUED)
        .expires(EXPIRES)
        .embed("allow", ComponentRole::Verify, allow_bytes.clone())
        .verify_order(vec!["allow".into()])
        .build();
    let no_op_env = issue(
        &no_op_manifest,
        &bag_of(allow_bytes),
        &signer,
    )?;
    write_pair(&dir, "no-op", &no_op_env, &ok_toml("Allow", 1, 0))?;

    Ok(())
}

// ─── Entry point ──────────────────────────────────────────────────

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let root: PathBuf = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("spec/conformance/fixtures"));
    fs::create_dir_all(&root)?;

    write_delegation(&root)?;
    write_delegation_failures(&root)?;
    write_timing(&root)?;
    write_phase6_produce(&root)?;
    write_phase6_explain(&root)?;
    write_phase6_delegate(&root)?;
    write_phase6_authorize(&root)?;

    println!("all fixtures written under {}", root.display());
    Ok(())
}
