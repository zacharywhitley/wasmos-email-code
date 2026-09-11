//! Runs at every build to embed the optimized component bytes.
//! `include_bytes!` inlines them; the runtime path then just hands
//! this slice to wasmos.

const COMPONENT: &[u8] = include_bytes!(env!("COMPONENT_OPT_WASM"));

fn main() {
    println!(
        "embedded optimized component: {} bytes",
        COMPONENT.len()
    );
    // In a real wasmos consumer this is where you'd hand COMPONENT to
    // the runtime — e.g. via a wasmos artifact-cache put, or a direct
    // instantiate call — instead of shipping a separate .wasm file.
}
