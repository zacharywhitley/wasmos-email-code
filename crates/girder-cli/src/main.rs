//! Girder operator CLI (DESIGN.md §16).
//!
//! Phase 0 stub: proves the workspace links end-to-end. M0 turns this into
//! "spawn a component actor from a `.wasm`, send it a message, print the
//! reply".

fn main() {
    // Touch girder-core so the dependency edge is real and the vocabulary
    // compiles into the binary.
    let name = girder_core::ActorName::new("girder");
    println!(
        "girder {} — Phase 0 skeleton. Next: M0 (see IMPLEMENTATION.md).",
        name
    );
    println!("actor contract: wit/actor.wit (S0, resolved)");
}
