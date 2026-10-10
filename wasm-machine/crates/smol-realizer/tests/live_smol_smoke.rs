//! V.2 — Live smolfleet smoke test.
//!
//! Only runs when both:
//! - `SMOL_CLOUD_TOKEN=smk_...` is set in the environment, and
//! - the `smolvm` binary is on PATH (or `$SMOLVM` overrides).
//!
//! Otherwise the test prints its reason and returns early — matching
//! the "skip-with-reason, not fail" pattern used elsewhere in
//! wasm-machine for optional-tool paths. Written so a CI job without
//! smol credentials still runs this file and reports a clean skip.
//!
//! Also resolves open questions Q1 (does smolmachines' `.image(ref)`
//! accept `.smolmachine` registry references?) and Q2 (does smolfleet
//! accept `@sha256:…` digests on `machine_create`?) from
//! `wasm-machine/docs/design/smol-target.md` — a successful run with
//! either reference shape answers the respective question.

#![cfg(feature = "sdk")]

use std::collections::BTreeMap;

use smol_realizer::{deploy, SmolDeploySpec, SmolResources};

/// Returns `None` with a diagnostic if the environment can't drive this test.
fn preflight() -> Option<&'static str> {
    if std::env::var_os("SMOL_CLOUD_TOKEN").is_none() {
        return Some("SMOL_CLOUD_TOKEN not set");
    }
    // Honour $SMOLVM for an override; fall back to a PATH lookup.
    let bin = std::env::var_os("SMOLVM").unwrap_or_else(|| "smolvm".into());
    // Can't rely on `which` without a dep; a `smolvm --version` dry
    // run is cheap and tells us the binary resolves.
    let probe = std::process::Command::new(&bin).arg("--version").output();
    if probe.is_err() {
        return Some("smolvm binary not resolvable (set $SMOLVM or add to PATH)");
    }
    None
}

#[tokio::test]
async fn live_smol_smoke_tag_reference() {
    if let Some(reason) = preflight() {
        eprintln!("SKIP live_smol_smoke_tag_reference: {reason}");
        return;
    }

    let spec = SmolDeploySpec {
        pack_path: None,
        registry_ref: "library/alpine:latest".into(),
        registry_base: None,
        api_base: std::env::var("SMOL_API_BASE").ok(),
        resources: SmolResources {
            cpus: Some(1),
            memory_mb: Some(128),
            disk_gb: None,
        },
        env: BTreeMap::new(),
        arch: None,
        name: Some("wasmos-smoke-tag".into()),
    };

    let handle = deploy(spec).await.expect("smol deploy returned Err");
    assert!(!handle.id.is_empty(), "machine id was empty: {handle:?}");
    assert_eq!(handle.registry_ref, "library/alpine:latest");
    eprintln!(
        "live smol smoke OK (tag): id={} state={}",
        handle.id, handle.state
    );
    // Teardown — delete the machine so the user's smol account doesn't
    // accumulate orphans every live run. Isolated to spawn_blocking
    // because the SDK is sync.
    let id = handle.id.clone();
    let deleted = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let connect = smolmachines::ConnectOptions::cloud();
        let m = smolmachines::Machine::connect_with(&id, &connect)
            .map_err(|e| format!("connect {id}: {e}"))?;
        m.delete().map_err(|e| format!("delete {id}: {e}"))?;
        Ok(())
    })
    .await
    .expect("join")
    .map_err(|e| format!("teardown: {e}"));
    match deleted {
        Ok(()) => eprintln!("teardown OK (deleted {})", handle.id),
        Err(e) => eprintln!(
            "WARN teardown failed for {}: {e} — may need manual cleanup",
            handle.id
        ),
    }
}

/// Manual-use helper for deleting specific machines left over from
/// previous V.2 runs that didn't tear down. Gated on
/// `SMOL_DELETE_IDS=mach-xxx,mach-yyy` env var.
#[tokio::test]
async fn delete_specific_machines() {
    if std::env::var_os("SMOL_CLOUD_TOKEN").is_none() {
        eprintln!("SKIP delete_specific_machines: SMOL_CLOUD_TOKEN not set");
        return;
    }
    let Some(ids_env) = std::env::var("SMOL_DELETE_IDS").ok() else {
        eprintln!("SKIP delete_specific_machines: SMOL_DELETE_IDS not set");
        return;
    };
    for id_raw in ids_env.split(',') {
        let id = id_raw.trim().to_string();
        if id.is_empty() {
            continue;
        }
        let r = tokio::task::spawn_blocking(move || -> Result<String, String> {
            let connect = smolmachines::ConnectOptions::cloud();
            let m = smolmachines::Machine::connect_with(&id, &connect)
                .map_err(|e| format!("connect {id}: {e}"))?;
            m.delete().map_err(|e| format!("delete {id}: {e}"))?;
            Ok(id)
        })
        .await
        .expect("join");
        match r {
            Ok(id) => eprintln!("deleted {id}"),
            Err(e) => eprintln!("WARN {e}"),
        }
    }
}

#[tokio::test]
async fn live_smol_smoke_digest_reference() {
    if let Some(reason) = preflight() {
        eprintln!("SKIP live_smol_smoke_digest_reference: {reason}");
        return;
    }

    // Smol docs don't guarantee @sha256:... refs resolve on
    // machine_create (only on `smolvm pack pull`). The test exists
    // specifically to probe this — if it fails with an SDK error the
    // Q2 answer in smol-target.md flips to "tag-only".
    let Some(digest_ref) = std::env::var("SMOL_SMOKE_DIGEST_REF").ok() else {
        eprintln!(
            "SKIP live_smol_smoke_digest_reference: SMOL_SMOKE_DIGEST_REF \
             not set (expected: library/foo@sha256:...)"
        );
        return;
    };

    let spec = SmolDeploySpec {
        pack_path: None,
        registry_ref: digest_ref.clone(),
        registry_base: None,
        api_base: std::env::var("SMOL_API_BASE").ok(),
        resources: SmolResources {
            cpus: Some(1),
            memory_mb: Some(128),
            disk_gb: None,
        },
        env: BTreeMap::new(),
        arch: None,
        name: Some("wasmos-smoke-digest".into()),
    };

    match deploy(spec).await {
        Ok(handle) => {
            eprintln!(
                "live smol smoke OK (digest): id={} ref={}",
                handle.id, digest_ref
            );
            // Teardown — mirror the tag test's cleanup so repeat runs
            // don't accumulate orphans.
            let id = handle.id.clone();
            let _ = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let connect = smolmachines::ConnectOptions::cloud();
                let m = smolmachines::Machine::connect_with(&id, &connect)
                    .map_err(|e| format!("connect {id}: {e}"))?;
                m.delete().map_err(|e| format!("delete {id}: {e}"))?;
                eprintln!("teardown OK (deleted {id})");
                Ok(())
            })
            .await;
        }
        Err(e) => panic!("digest-ref deploy failed; Q2 answer is tag-only: {e}"),
    }
}
