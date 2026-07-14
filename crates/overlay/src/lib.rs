//! WASI Preview 2 filesystem overlay decorator.
//!
//! Union-mount semantics over a `base` + `overlay` pair of
//! [`overlay-fs:backing`] providers. Reads fall through from overlay
//! to base; writes always land in the overlay (with copy-up when the
//! path only exists in the base); deletions leave a whiteout marker
//! in the overlay so the base entry stops leaking through the
//! merged view.
//!
//! This crate is a `wasm32-wasip2` component. Build with
//! `cargo component build --release`. Compose against a wasip2
//! consumer with `wac plug`.
//!
//! ## Status
//!
//! Scaffold. Bindings + module structure in place; the actual
//! decorator methods are stubs that panic. Subsequent commits fill
//! in whiteouts, copy-up, and the merged readdir.

#[allow(warnings)]
mod bindings;

// Component-model export shim. `cargo component build` invokes
// wit-bindgen on the world declared in `Cargo.toml`; the generated
// module lives in `bindings.rs`. The real trait impls will land here
// in follow-up commits.
