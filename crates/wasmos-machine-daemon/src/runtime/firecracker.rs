//! `FirecrackerRuntime` — Linux-only runtime. Scaffold.
//!
//! Slice 3 lands the trait and the daemon ownership root; the
//! Firecracker glue is a scaffold with an explicit `Unavailable`
//! return path because the dev host is macOS and the audit
//! surfaced a latent `kill_on_drop` child-drop issue in
//! `wasmos-exec-provider-firecracker::launch_vm` that would be
//! irresponsible to work around without a Linux host to test on.
//!
//! Slice 3b (Linux-host validation):
//!   - `pub(crate)` → `pub` for the five launch helpers in
//!     `wasmos-exec-provider-firecracker` (`materialize_rootfs`,
//!     `spawn_firecracker`, `wait_for_socket`,
//!     `api::plan_boot_requests`, `api::send_boot_sequence`).
//!   - Call those helpers from here (no `LeaseId`, no
//!     `WorkerLease`), holding the `tokio::process::Child` in
//!     `FirecrackerInner`.
//!   - Observe via `GET /` on the Firecracker API UDS.
//!   - Fix the kill_on_drop drop-handle issue in the provider.
//!   - Boot assets: substrate-owned `<state>/runtime-boot/`;
//!     non-persistent; NOT the machine's durable rootfs
//!     (M1-13 stays explicitly unsolved).

use std::path::Path;

use async_trait::async_trait;

use super::{MachineRuntime, Realization, RealizeError};

pub struct FirecrackerRuntime {
    /// Slice 3b will fill this with the real config path, boot
    /// asset locations, and jailer settings.
    pub _unused: (),
}

impl FirecrackerRuntime {
    pub fn new() -> Self {
        Self { _unused: () }
    }
}

impl Default for FirecrackerRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MachineRuntime for FirecrackerRuntime {
    fn name(&self) -> &'static str {
        "firecracker"
    }

    async fn realize(
        &self,
        _machine_urn: &str,
        _state_dir: &Path,
        _machine_durable_dir: Option<&Path>,
    ) -> Result<Realization, RealizeError> {
        Err(RealizeError::Unavailable(
            "firecracker runtime is a slice-3 scaffold; the launch \
             mechanism exists in wasmos-exec-provider-firecracker but \
             is entangled with WorkerLease ownership and a latent \
             kill_on_drop issue. slice 3b lands the honest wrapper on a \
             linux + KVM host. see docs/research/campaign-ii-product-spine.md"
                .to_string(),
        ))
    }
}
