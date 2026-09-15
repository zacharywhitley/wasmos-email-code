//! `fortunecookie:authorization-request@0.1.0` WIT — shipped as a
//! Rust crate so downstream cargo-component guests can pick up the
//! package via a path dep without reaching outside the runtime
//! workspace.
//!
//! # What this crate provides
//!
//! * [`WIT_DIR`] — an absolute path (baked in at build time via
//!   `env!("CARGO_MANIFEST_DIR")`) to the `wit/` directory that
//!   contains the eight symlinked package files.
//!
//! # How to consume it from a cargo-component guest
//!
//! Add this crate as a path dep in the guest's `Cargo.toml`, then
//! point cargo-component's `[package.metadata.component.target]` at
//! the WIT files inside via a relative path:
//!
//! ```toml
//! # guest Cargo.toml
//! [package.metadata.component]
//! package = "your:guest"
//! [package.metadata.component.target]
//! path = "../fc-authz-request-wit/wit"
//! world = "client"
//! ```
//!
//! The bindgen'd Rust lives in the guest crate; this crate does not
//! itself invoke `wit-bindgen!` because the async/future/stream
//! shapes in the WIT need a target-appropriate runtime (wasmtime
//! for host bindings, wit-bindgen 0.60+ for a guest) and picking one
//! here would leak that runtime into every downstream consumer.
//!
//! # Drift guard
//!
//! `tests/drift.rs` parses the WIT via `wit-parser` and asserts that
//! every field the Rust `fc_authz_request` vocabulary defines has a
//! matching entry in the WIT record, and vice versa. See that test
//! for what is checked.

/// Absolute path (at compile time) to the packaged WIT directory.
/// Downstream cargo-component crates that add this crate as a path
/// dep can reference the WIT via `{{PACKAGE_ROOT}}/wit`.
pub const WIT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/wit");

/// The eight WIT file names shipped in [`WIT_DIR`], in stable order
/// so a documentation build lists them consistently.
pub const WIT_FILES: [&str; 8] = [
    "types.wit",
    "requirements.wit",
    "human.wit",
    "authorization.wit",
    "requests.wit",
    "events.wit",
    "responses.wit",
    "world.wit",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn wit_dir_contains_every_expected_file() {
        let dir = PathBuf::from(WIT_DIR);
        for name in WIT_FILES {
            let path = dir.join(name);
            assert!(
                path.exists(),
                "expected WIT file at {} (WIT_DIR + {})",
                path.display(),
                name
            );
        }
    }
}
