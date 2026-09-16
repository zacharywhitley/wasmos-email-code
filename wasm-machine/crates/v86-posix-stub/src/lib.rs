//! `v86:posix-stub/v86-posix-stub` — a 1-KB-ish component that satisfies the
//! `v86:posix/process@0.1.0` import slot by returning `guest-not-ready` for
//! every `spawn`.
//!
//! What this is for. The python-wasm side (cpython-ext/_v86_posix) and the
//! composectl plan (plans/python-v86.json) are both wired against
//! `v86:posix/process@0.1.0`. Until v86-component proper grows a real
//! implementation that dispatches `spawn` into a guest-side `execve` (the
//! follow-on work tracked in v86 wit/posix.wit + docs/posix-extension-wit.md),
//! composing the python+v86 plan needs *something* to plug into that import
//! slot. This crate is that something — a strict-stub component that
//! satisfies the interface structurally so the plan is instantiable
//! end-to-end. Every `spawn` returns `SpawnError::GuestNotReady`, which is
//! honest about what the system can do today and matches the retriable-
//! transient semantics the WIT variant documents.
//!
//! Replacing this with the real impl is a drop-in swap at the composectl
//! plan level (different content digest for the `v86` component slot); no
//! consumer of the WIT changes.
//!
//! Build: `cargo build --release --target wasm32-wasip2 -p v86-posix-stub`.

#[allow(dead_code, async_fn_in_trait, unused_imports, clippy::all)]
mod v86_posix_stub;

use v86_posix_stub::exports::v86::posix::process::{
    ExitStatus, Guest, GuestProcess, InputStream, OutputStream, Process, SignalError,
    SpawnError, SpawnOptions,
};

struct Component;

/// Never actually constructed — `spawn` always errors. Present so the
/// resource type the WIT defines has an inhabitant for the bindgen.
pub struct StubProcess(());

impl GuestProcess for StubProcess {
    fn pid(&self) -> u32 {
        0
    }

    fn take_stdin(&self) -> Option<OutputStream> {
        None
    }

    fn take_stdout(&self) -> Option<InputStream> {
        None
    }

    fn take_stderr(&self) -> Option<InputStream> {
        None
    }

    fn signal(&self, _signum: u32) -> Result<(), SignalError> {
        Err(SignalError::NoSuchProcess)
    }

    fn wait(&self) -> ExitStatus {
        // Defensive default — a real Process would block here. Stub never
        // gets to this codepath because `spawn` always fails, but if a
        // caller somehow holds a StubProcess (e.g. test harness), return
        // `exited(0)` rather than hang.
        ExitStatus::Exited(0)
    }

    fn try_wait(&self) -> Option<ExitStatus> {
        None
    }
}

impl Guest for Component {
    type Process = StubProcess;

    fn spawn(_opts: SpawnOptions) -> Result<Process, SpawnError> {
        Err(SpawnError::GuestNotReady)
    }
}

v86_posix_stub::export!(Component with_types_in v86_posix_stub);
