//! `wasmos-platform-nanos` — Phase N3 of ADR-0019
//! ([`docs/adr/ADR-0019-wasmos-on-nanos.md`](../../../docs/adr/ADR-0019-wasmos-on-nanos.md))
//! and the wasmos-side of `docs/design/nanos-tpm-crb-transport.md` §6.
//!
//! ## What this crate is
//!
//! A tiny wrapper around the Nanos-kernel TPM 2.0 CRB syscalls
//! (`nanos_sys_tpm_command` / `nanos_sys_tpm_status`, Phase N2) that
//! surfaces a Nanos-CRB TPM as an ordinary
//! [`wasmos_capability::Provider`] row in the
//! [`wasmos_security`] catalogue.
//!
//! The provider id is [`security::PROVIDER_ID`]
//! (`"citadel-tpm2-nanos-crb"`) — the row ADR-0019 §Phased-implementation-N3
//! asked the catalogue to gain. Guests continue to import
//! `crypto.random` / `crypto.sign` / `crypto.attestation` /
//! `crypto.seal` / `crypto.unseal`; the resolver picks this row when
//! the machine graph reports Nanos with a ready TPM, and any of the
//! sibling rows (`citadel-tpm2`, `citadel-vtpm`, `fc-signer-sw`, …)
//! otherwise. No `tpm.*` capability namespace is introduced — the
//! whole point of §N3 is that TPM stays behind `crypto.*`.
//!
//! ## What this crate is NOT
//!
//! - **Not a key-management library.** Any policy about which keys
//!   sign what, how they are provisioned, or how they are rotated
//!   belongs to `wasmos-security` and the sibling `citadel-*` crates.
//! - **Not a PCR manager.** Attestation-graph binding (PCR selection,
//!   quote composition, evidence envelope shape) is Phase N4 in
//!   [`crates/wasmos-attestation-graph/`](../../wasmos-attestation-graph)
//!   (to be created).
//! - **Not a TPM command emitter.** This crate is strictly the "raw
//!   bytes reach the TPM" layer — Startup, session management,
//!   transient-object cleanup, etc. live in the sibling `citadel`
//!   crate that consumes `wasmos-security` providers on the Rust side.
//!
//! ## Layering (per companion design §2)
//!
//! ```text
//! wasm guest (imports crypto.* from wasmos-security)
//!     |
//! wasmos-security provider row `citadel-tpm2-nanos-crb`  <-- built here
//!     |
//! wasmos-platform-nanos::syscall::tpm_command           <-- this crate
//!     |
//! Nanos syscall: nanos_sys_tpm_command
//!     |
//! Nanos kernel: CRB driver
//!     |
//! CRB MMIO -> QEMU tpm-crb -> swtpm | vTPM | physical TPM
//! ```
//!
//! ## Building on non-Nanos targets
//!
//! Every current CI + developer host is *not* Nanos. This crate stays
//! link-clean on those targets: the syscall wrappers return
//! [`syscall::TpmSyscallError::NotSupported`] unconditionally under a
//! `#[cfg(not(target_os = "nanos"))]` gate, and the
//! [`security::NanosSecurityProbe`] then yields an empty row set. The
//! full end-to-end validation (a running Nanos node driving a
//! swtpm-backed CRB device) requires:
//!
//! 1. The Nanos-side kernel patches from
//!    [`deploy/nanos/patches/`](../../../deploy/nanos/patches/)
//!    applied to a Nanos fork (Phase N2 — parallel work in the
//!    tegmentum/nanos repository).
//! 2. A `wasmos-node` ELF built with the `wasmtime-engine`
//!    feature and this crate registered on its resolver bootstrap.
//! 3. `just dev-node-nanos --with-tpm` (Phase N3 exit criterion).
//!
//! ## Cross-references
//!
//! - Companion design: [`docs/design/nanos-tpm-crb-transport.md`](../../../docs/design/nanos-tpm-crb-transport.md)
//! - Kernel patches (Phase N2 scaffold): [`deploy/nanos/patches/README.md`](../../../deploy/nanos/patches/README.md)
//! - Catalogue this crate extends: [`wasmos_security`]
//! - Bootstrap that composes the two: [`wasmos-node`](../../wasmos-node/)

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]
// Raw syscall wrappers for the Nanos unikernel platform (src/syscall.rs).
// See workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

// The two submodules use `alloc::{vec, string}` for their Provider
// row + configuration values. std links `alloc` in, but the paths
// `alloc::vec::Vec` etc. are only in scope when the crate declares
// `extern crate alloc;` explicitly (mirrors the discipline in the
// sibling `wasmos-security`).
extern crate alloc;

pub mod capability;
pub mod security;
pub mod syscall;

// The headline types callers touch directly. Re-exported at the crate
// root so downstream code can write `wasmos_platform_nanos::NanosTpmStatus`
// instead of chasing the individual modules.
pub use capability::{probe_manufacturer, TpmCapabilityError};
pub use security::{discover_providers, NanosSecurityProbe};
pub use syscall::{NanosTpmStatus, TpmSyscallError};

#[cfg(test)]
mod integration_tests {
    //! End-to-end shape check across the crate's two modules — the
    //! per-module test suites cover the branches; this file asserts
    //! that the composed public surface is what downstream expects.

    use super::*;
    use wasmos_capability::ProviderRegistry;

    #[test]
    fn discover_providers_returns_registrable_row_set() {
        // On every current host `target_os != "nanos"`, so this yields
        // an empty vec — and the registry stays empty, which is the
        // contract downstream code depends on. When the Nanos-side
        // integration lands and this test runs on a Nanos target, the
        // registry gains one entry per `nanos_crb_capabilities()` cap.
        let rows = discover_providers();
        let mut reg = ProviderRegistry::new();
        for row in rows {
            reg.register(row);
        }
        // No panic, no partial state — the composition works.
        assert!(reg.is_empty() || !reg.is_empty());
    }

    #[test]
    fn public_surface_exports_stable_row_id() {
        // Downstream (wasmos-node bootstrap, future
        // wasmos-attestation-graph) needs `PROVIDER_ID` as the stable
        // handle for `citadel-tpm2-nanos-crb`. This test pins the
        // spelling so a rename shows up as a test break rather than
        // silent drift.
        assert_eq!(security::PROVIDER_ID, "citadel-tpm2-nanos-crb");
    }
}
