//! `v86:posix-host/v86-posix-host` — wasm component exporting
//! `v86:posix/process@0.1.0`, backed by a file mailbox at
//! `/workspace/posix-mailbox/` that an in-guest helper drains via
//! fork/execve.
//!
//! Drop-in replacement for `v86-posix-stub`: same export world, different
//! content digest. Swap `V86_POSIX_COMPONENT_WASM` at compose time to
//! switch from stub to this artifact.
//!
//! See [`~/git/v86/docs/posix-spawn-impl.md`] for the full design,
//! including the two-phase plan and the wire format.
//!
//! ## Status: Phase 1 scaffolding
//!
//! This crate compiles and validates as a wasi-p2 component with the
//! expected export surface, but it does *not yet* drive a working
//! end-to-end spawn. What's missing:
//!
//! * the in-guest helper (`workspace/posix-helper.sh`) — Phase 1 / next
//!   session,
//! * the `workspace/init` change to launch the helper at boot —
//!   next session,
//! * stdio-piping (`StdioSpec::Piped`) — Phase 2.
//!
//! In its current form `spawn` reports `SpawnError::GuestNotReady` if the
//! mailbox dir is missing (preserving the stub's contract for callers
//! that branch on this) and `SpawnError::ExecFailed` if the response
//! file never appears within the polling budget. The actual mailbox
//! file I/O lives in [`mailbox`]; the WIT trait impls in
//! [`exports::impls`].

#[allow(dead_code, async_fn_in_trait, unused_imports, clippy::all)]
mod v86_posix_host;

mod mailbox;

use v86_posix_host::exports::v86::posix::process::{
    ExitStatus, Guest, GuestProcess, InputStream, OutputStream, Process, SignalError,
    SpawnError, SpawnOptions, StdioSpec,
};

use mailbox::Mailbox;
use v86_posix_wire::{SpawnFailKind, SpawnOutcome, SpawnRequest, WIRE_VERSION};

struct Component;

/// A process tracked through the mailbox: `seq` is the wire-protocol
/// correlator and the (cached) outcome arrives at spawn time (Phase 1
/// helper writes the response only after the child has exited).
pub struct PosixProcess {
    seq: u64,
    /// Cached exit status. In Phase 1 this is populated synchronously
    /// during `spawn` (the helper waits for the child before writing
    /// the response), so `wait` is a no-op that returns the cached
    /// value. In Phase 2 it starts as `None` and `wait` reads the
    /// response file.
    cached_status: std::cell::Cell<Option<ExitStatus>>,
}

impl GuestProcess for PosixProcess {
    fn pid(&self) -> u32 {
        // Phase 1 doesn't surface the guest pid (the wire format doesn't
        // carry it yet). Return seq so callers have a stable identifier
        // even if it isn't the kernel-side pid.
        // Phase 2 wire-format addition: include pid in a `SpawnStarted`
        // header sent before the final exit response.
        self.seq as u32
    }

    fn take_stdin(&self) -> Option<OutputStream> {
        None // Phase 2
    }
    fn take_stdout(&self) -> Option<InputStream> {
        None // Phase 2
    }
    fn take_stderr(&self) -> Option<InputStream> {
        None // Phase 2
    }

    fn signal(&self, _signum: u32) -> Result<(), SignalError> {
        // Phase 1: the helper has no signal channel yet. Return
        // no-such-process so callers (e.g. subprocess.send_signal after
        // the child has exited) see a stdlib-typical no-op rather than
        // a hard error.
        Err(SignalError::NoSuchProcess)
    }

    fn wait(&self) -> ExitStatus {
        // Cached at spawn time in Phase 1.
        self.cached_status
            .get()
            .unwrap_or(ExitStatus::Exited(-1))
    }

    fn try_wait(&self) -> Option<ExitStatus> {
        self.cached_status.get()
    }
}

impl Guest for Component {
    type Process = PosixProcess;

    fn spawn(opts: SpawnOptions) -> Result<Process, SpawnError> {
        // Phase 1 rejects Piped stdio explicitly. Callers wanting
        // capture_output / communicate will see this until Phase 2.
        for (spec, name) in [
            (&opts.stdin, "stdin"),
            (&opts.stdout, "stdout"),
            (&opts.stderr, "stderr"),
        ] {
            if matches!(spec, StdioSpec::Piped) {
                return Err(SpawnError::ExecFailed(format!(
                    "{name}=PIPE not supported until Phase 2; \
                     use INHERIT or NULL"
                )));
            }
        }

        let mailbox = Mailbox::default_for_component()
            .map_err(|_| SpawnError::GuestNotReady)?;

        let seq = mailbox.next_seq().map_err(|e| {
            SpawnError::ExecFailed(format!("could not allocate seq: {e}"))
        })?;

        let req = SpawnRequest {
            version: WIRE_VERSION,
            seq,
            program: opts.program,
            args: opts.args,
            env: opts.env.into_iter().collect(),
            cwd: opts.cwd,
            stdin: spec_to_wire(&opts.stdin),
            stdout: spec_to_wire(&opts.stdout),
            stderr: spec_to_wire(&opts.stderr),
        };

        let resp = mailbox.send_and_wait(req).map_err(|e| match e {
            mailbox::MailboxError::HelperUnresponsive => SpawnError::ExecFailed(
                "in-guest posix-helper unresponsive — \
                 is /workspace/posix-helper.sh running?"
                    .into(),
            ),
            mailbox::MailboxError::Io(msg) => {
                SpawnError::ExecFailed(format!("mailbox I/O: {msg}"))
            }
            mailbox::MailboxError::Decode(msg) => {
                SpawnError::ExecFailed(format!("helper returned malformed response: {msg}"))
            }
        })?;

        match resp.outcome {
            SpawnOutcome::Exited { code } => Ok(Process::new(PosixProcess {
                seq,
                cached_status: std::cell::Cell::new(Some(ExitStatus::Exited(code))),
            })),
            SpawnOutcome::Signaled { signum } => Ok(Process::new(PosixProcess {
                seq,
                cached_status: std::cell::Cell::new(Some(ExitStatus::Signaled(signum))),
            })),
            SpawnOutcome::SpawnFailed { kind, message } => Err(match kind {
                SpawnFailKind::ProgramNotFound => SpawnError::ProgramNotFound(message),
                SpawnFailKind::ExecFailed => SpawnError::ExecFailed(message),
                SpawnFailKind::InvalidArgument => SpawnError::InvalidArgument(message),
                SpawnFailKind::Other => SpawnError::ExecFailed(message),
            }),
        }
    }
}

fn spec_to_wire(spec: &StdioSpec) -> v86_posix_wire::StdioSpec {
    match spec {
        StdioSpec::Inherit => v86_posix_wire::StdioSpec::Inherit,
        StdioSpec::Piped => v86_posix_wire::StdioSpec::Piped, // unreachable in Phase 1
        StdioSpec::Null => v86_posix_wire::StdioSpec::Null,
    }
}

v86_posix_host::export!(Component with_types_in v86_posix_host);
