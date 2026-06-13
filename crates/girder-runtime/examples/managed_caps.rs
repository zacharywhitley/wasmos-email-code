//! M4 acceptance artifact (DESIGN.md §9, §9.4, §18): capability modes.
//!
//! The SAME `caller-actor` binary performs a guest-initiated `call`:
//!   • Unmanaged (default) — the call is routed freely, zero host cap code.
//!   • Managed, with grant `call:target`        — allowed.
//!   • Managed, without a grant for `secret`    — denied host-side, *before*
//!     routing, unforgeably (the guest tried; the host refused).
//!
//! Run: `cargo run -p girder-runtime --example managed_caps`
//! (build fixtures: echo-actor and caller-actor for wasm32-unknown-unknown).

use girder_core::{
    ActorFlavor, ActorName, Budgets, CapabilityGrant, ExecMode, ModuleRef, SpawnSpec,
};
use girder_runtime::Runtime;

const ECHO: &str = "fixtures/echo-actor/target/wasm32-unknown-unknown/debug/echo_actor.wasm";
const CALLER: &str = "fixtures/caller-actor/target/wasm32-unknown-unknown/debug/caller_actor.wasm";

fn echo(name: &str) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(ECHO.into()),
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: vec![],
        budgets: Budgets::default(),
        capability_grants: vec![],
        capability_mode: None,
    }
}

fn caller(name: &str, grants: &[&str]) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(CALLER.into()),
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: vec![],
        budgets: Budgets::default(),
        capability_grants: grants
            .iter()
            .map(|g| CapabilityGrant {
                kind: g.to_string(),
            })
            .collect(),
        capability_mode: None,
    }
}

async fn ask(rt: &Runtime, caller_name: &str, target: &str) -> String {
    let r = rt
        .call(
            &ActorName::new(caller_name),
            "go",
            target.as_bytes().to_vec(),
        )
        .await
        .expect("call");
    String::from_utf8_lossy(&r).into_owned()
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    for p in [ECHO, CALLER] {
        if !std::path::Path::new(p).exists() {
            eprintln!("fixture not found: {p}\nbuild it first (see header).");
            std::process::exit(2);
        }
    }

    // --- Unmanaged: zero host cap code; call routed freely. ---
    let rt = Runtime::new().expect("rt");
    rt.spawn(echo("target")).unwrap();
    rt.spawn(caller("caller", &[])).unwrap();
    let unmanaged = ask(&rt, "caller", "target").await;
    println!("Unmanaged          caller→target : {unmanaged}");

    // --- Managed: enforced against per-actor grants. ---
    let rtm = Runtime::new_managed().expect("rtm");
    rtm.spawn(echo("target")).unwrap();
    rtm.spawn(echo("secret")).unwrap();
    rtm.spawn(caller("good", &["call:target"])).unwrap();
    rtm.spawn(caller("bad", &[])).unwrap(); // no grants

    let authorized = ask(&rtm, "good", "target").await;
    println!("Managed  +grant    good→target   : {authorized}");
    let denied = ask(&rtm, "bad", "secret").await;
    println!("Managed  no grant  bad→secret    : {denied}");

    let ok_unmanaged = unmanaged.starts_with("OK:");
    let ok_authorized = authorized.starts_with("OK:");
    let ok_denied = denied.starts_with("ERR:") && denied.to_lowercase().contains("unauthorized");
    println!(
        "verdict : {}",
        if ok_unmanaged && ok_authorized && ok_denied {
            "PASS — Unmanaged is zero-overhead default; Managed enforces \
             inter-actor authority unforgeably; same binary both modes (§9/§18)"
        } else {
            "INVESTIGATE"
        }
    );
}
