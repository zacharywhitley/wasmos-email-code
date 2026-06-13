//! Full Managed capability model (DESIGN.md §9.2/§9.3): unforgeable
//! owner-bound handles, cross-actor delegation, transitive revocation.
//!
//! Proves:
//!   1. a granted capability confers call authority;
//!   2. the handle is **unforgeable** — another actor that knows the integer
//!      cannot use it (host binds it to the owner's name);
//!   3. `delegate` confers scoped authority to another actor;
//!   4. revoking the root **cascades** to every delegated descendant.
//!
//! Run: `cargo run -p girder-runtime --example full_caps`
//! (build fixtures: echo-actor and caps-actor for wasm32-unknown-unknown).

use girder_core::{
    ActorFlavor, ActorName, Budgets, CapabilityGrant, ExecMode, ModuleRef, SpawnSpec,
};
use girder_runtime::Runtime;

const ECHO: &str = "fixtures/echo-actor/target/wasm32-unknown-unknown/debug/echo_actor.wasm";
const CAPS: &str = "fixtures/caps-actor/target/wasm32-unknown-unknown/debug/caps_actor.wasm";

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

fn caps(name: &str, grants: &[&str]) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(CAPS.into()),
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

async fn ask(rt: &Runtime, who: &str, cmd: &str) -> String {
    let r = rt
        .call(&ActorName::new(who), "go", cmd.as_bytes().to_vec())
        .await
        .expect("call");
    String::from_utf8_lossy(&r).into_owned()
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    for p in [ECHO, CAPS] {
        if !std::path::Path::new(p).exists() {
            eprintln!("fixture not found: {p}\nbuild it first (see header).");
            std::process::exit(2);
        }
    }

    let rt = Runtime::new_managed().expect("managed runtime");
    rt.spawn(echo("service")).unwrap();
    rt.spawn(caps("alice", &["call:service"])).unwrap(); // granted a root
    rt.spawn(caps("bob", &[])).unwrap(); // granted nothing

    let root = ask(&rt, "alice", "whoami").await;
    let root: u64 = root.trim().parse().expect("alice should have one root cap");
    println!("1. alice root capability        : {root}");

    let a_call = ask(&rt, "alice", &format!("call {root} service")).await;
    println!("2. alice call(root, service)    : {a_call}");

    let b_forge = ask(&rt, "bob", &format!("call {root} service")).await;
    println!("3. bob   call(root, service)    : {b_forge}   (forgery attempt)");

    let deleg = ask(&rt, "alice", &format!("delegate {root} bob")).await;
    let child: u64 = deleg
        .strip_prefix("CAP:")
        .and_then(|s| s.trim().parse().ok())
        .expect("delegate should mint a child");
    println!("4. alice delegate(root → bob)   : child {child}");

    let b_deleg = ask(&rt, "bob", &format!("call {child} service")).await;
    println!("5. bob   call(child, service)   : {b_deleg}");

    let rev = ask(&rt, "alice", &format!("revoke {root}")).await;
    println!("6. alice revoke(root)           : {rev}");

    let b_after = ask(&rt, "bob", &format!("call {child} service")).await;
    println!("7. bob   call(child) post-revoke: {b_after}   (cascade)");

    let pass = a_call.starts_with("OK:")
        && b_forge.starts_with("ERR:")
        && b_forge.to_lowercase().contains("unauthorized")
        && b_deleg.starts_with("OK:")
        && rev == "REVOKED"
        && b_after.starts_with("ERR:")
        && b_after.to_lowercase().contains("revoked");
    println!(
        "verdict : {}",
        if pass {
            "PASS — unforgeable owner-bound handles; delegation confers scoped \
             authority; revocation cascades transitively (§9.2/§9.3)"
        } else {
            "INVESTIGATE"
        }
    );
}
