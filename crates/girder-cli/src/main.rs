//! Girder operator CLI (DESIGN.md §16).
//!
//! M0 demo: spawn a turn-based component actor from a `.wasm`, `call` it, and
//! print the reply — the M0 acceptance round-trip.
//!
//! Usage: `girder [WASM_PATH] [MESSAGE]`
//! (defaults to the echo fixture + a sample message).

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::Runtime;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    // Built with: cargo component build --manifest-path fixtures/echo-actor \
    //   --target wasm32-unknown-unknown   (no WASI adapter → no wasi:* imports,
    //   consistent with DESIGN.md §11).
    let wasm = args.next().unwrap_or_else(|| {
        "fixtures/echo-actor/target/wasm32-unknown-unknown/debug/echo_actor.wasm".to_string()
    });
    let msg = args
        .next()
        .unwrap_or_else(|| "hello from girder M0".to_string());

    let rt = Runtime::new().map_err(|e| format!("runtime init: {e:#}"))?;

    let name = ActorName::new("echo");
    rt.spawn(SpawnSpec {
        module: ModuleRef::Path(wasm),
        name: name.clone(),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: Vec::new(),
        budgets: Budgets::default(),
        capability_grants: Vec::new(),
        capability_mode: None,
    })
    .map_err(|e| format!("spawn: {e:#}"))?;

    let reply = rt
        .call(&name, "echo", msg.into_bytes())
        .await
        .map_err(|e| format!("call: {e}"))?;

    println!("reply: {}", String::from_utf8_lossy(&reply));
    Ok(())
}
