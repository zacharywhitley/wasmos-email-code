//! ADR-0029 abstraction-side satisfier for
//! `wasmos:host/terminal@0.1.0`.
//!
//! Wraps a [`crate::HostTerminalBackend`] and exposes it as a
//! [`wasmos_runtime_api::SyncHostCall`] handler installed on the
//! consumer's [`HostImports`]. Consumers on the abstraction path
//! reach for [`HostTerminalService::install_on`]; consumers on a
//! raw wasmtime linker bridge the same handler via
//! `wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call`.
//!
//! ## Wire shape
//!
//! WIT interface at `wit/deps/wasmos-host/terminal.wit`. Wire
//! types [`crate::TerminalError`] + [`crate::SpawnOptions`] live
//! at the crate root and carry `#[derive(WitVariant/WitRecord)]`
//! for lift + lower.
//!
//! ## Resource lifecycle
//!
//! Each successful `open` allocates a fresh 32-bit `rep`, stores
//! the [`crate::PtySession`] under `rep` in a per-instance
//! `HashMap<u32, TerminalState>`, and hands the guest a
//! `Resource<PtyResource>`. `[method]pty.*` looks the session back
//! up by `rep`; `[resource-drop]pty` removes it. A `close` call
//! transitions the session to closed but leaves the map entry in
//! place until the guest drops the handle.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeResult,
};

use crate::{HostTerminalBackend, PtySession, SpawnOptions, TerminalError};

/// Canonical interface name the guest imports and this handler
/// registers under. Exposed so callers building bespoke
/// [`HostImports`] compositions can reference the same string
/// [`HostTerminalService::install_on`] uses internally.
pub const INTERFACE_NAME: &str = "wasmos:host/terminal@0.1.0";

// ── Resource marker + side-table state ─────────────────────────────

/// `HostResourceType` marker for the WIT `pty` resource. Consumers
/// accept `Resource<PtyResource>` in handler signatures; the
/// `#[host_iface]` classifier routes it through the
/// `HostCallContext` typed-resource helpers.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasmos:host/terminal", name = "pty")]
pub struct PtyResource;

/// Per-rep side-table state. Session wrapped in
/// `Arc<Mutex<...>>` so handler invocations for different `pty`
/// resources don't contend on one another — a slow
/// `[method]pty.read` on one rep does not block a fast
/// `[method]pty.write` on a different rep.
struct TerminalState {
    session: Arc<Mutex<Box<dyn PtySession>>>,
}

struct HostTerminalInner {
    backend: Arc<dyn HostTerminalBackend>,
    /// Monotonic rep allocator. Starts at 1 so a rep of 0 stays
    /// available as a sentinel for callers that need one.
    next_rep: u32,
    sessions: HashMap<u32, TerminalState>,
}

// ── Handler ────────────────────────────────────────────────────────

/// The abstraction-side host that satisfies [`INTERFACE_NAME`].
/// Owns the backend + the per-instance side table of live pty
/// sessions. `Send + Sync` because
/// [`wasmos_runtime_api::SyncHostCall`] requires it.
///
/// Construct via [`Self::new`], then wire onto a [`HostImports`]
/// via [`Self::install_on`].
///
/// Consumer example:
///
/// ```ignore
/// use wasmos_host_terminal::{HostTerminalService, PortablePtyBackend};
/// use wasmos_runtime_api::HostImports;
///
/// let handler = HostTerminalService::new(PortablePtyBackend::new());
/// let imports = handler.install_on(HostImports::new());
/// // then attach `imports` to the ExecutionContext at instantiate time
/// ```
pub struct HostTerminalService {
    inner: Mutex<HostTerminalInner>,
}

impl HostTerminalService {
    /// Wrap `backend` in a fresh handler. Each handler owns its
    /// own side table — one per instantiation, matching the
    /// per-instance shape used by
    /// [`wasmos_artifact_service_host`](../wasmos_artifact_service_host/index.html)'s
    /// handler.
    pub fn new(backend: impl HostTerminalBackend + 'static) -> Self {
        Self {
            inner: Mutex::new(HostTerminalInner {
                backend: Arc::new(backend),
                next_rep: 1,
                sessions: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for the standard
    /// chained-registration style.
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

/// Report of what [`install_matching`] actually installed.
/// Same shape as `wasmos-artifact-service-host`'s
/// `ArtifactServiceInstallation`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TerminalServiceInstallation {
    /// Whether the caller's component imports [`INTERFACE_NAME`]
    /// and this call therefore installed [`HostTerminalService`].
    pub installed: bool,
}

/// Install the [`HostTerminalService`] handler only when the
/// caller's [`CompiledComponent`](wasmos_runtime_api::CompiledComponent)
/// actually imports [`INTERFACE_NAME`] — reading the component's
/// import declarations and installing the handler only when it
/// appears. Same conditional-install shape as
/// `wasmos_artifact_service_host::install_matching`.
#[must_use]
pub fn install_matching(
    imports: HostImports,
    component: &wasmos_runtime_api::CompiledComponent,
    backend: impl HostTerminalBackend + 'static,
) -> (HostImports, TerminalServiceInstallation) {
    let names = component.imported_instance_names();
    let needed = names.iter().any(|n| n == INTERFACE_NAME);
    if needed {
        let handler = HostTerminalService::new(backend);
        (
            handler.install_on(imports),
            TerminalServiceInstallation { installed: true },
        )
    } else {
        (imports, TerminalServiceInstallation { installed: false })
    }
}

/// Wasmos-native handler impl. `#[host_iface(sync)]` classifies
/// each fn into a `SyncMethodHandler`, generates `SyncHostCall::call`
/// dispatch keyed on the WIT method name, and routes
/// `[resource-drop]pty` to the drop handler.
#[host_iface(sync)]
impl HostTerminalService {
    /// `open(opts) -> result<pty, terminal-error>` — validate
    /// `opts`, spawn through the backend, allocate a fresh
    /// [`PtyResource`] rep, stash the session, hand the guest a
    /// handle.
    fn open(
        &self,
        _ctx: &mut HostCallContext<'_>,
        opts: SpawnOptions,
    ) -> RuntimeResult<Result<Resource<PtyResource>, TerminalError>> {
        if opts.argv.is_empty() {
            return Ok(Err(TerminalError::SpawnFailed(
                "argv is empty".to_string(),
            )));
        }
        if opts.cols == 0 || opts.rows == 0 {
            return Ok(Err(TerminalError::SpawnFailed(format!(
                "invalid geometry cols={} rows={}",
                opts.cols, opts.rows
            ))));
        }
        // Backend spawn happens OUTSIDE the mutex — a slow
        // fork/exec would otherwise stall every other pty op.
        // The backend is an Arc<dyn ...>, cheap to clone under
        // a short lock.
        let backend = {
            let g = self.inner.lock().unwrap();
            Arc::clone(&g.backend)
        };
        match backend.spawn(opts) {
            Ok(session) => {
                let mut g = self.inner.lock().unwrap();
                let rep = g.next_rep;
                g.next_rep = g.next_rep.wrapping_add(1);
                g.sessions.insert(
                    rep,
                    TerminalState {
                        session: Arc::new(Mutex::new(session)),
                    },
                );
                Ok(Ok(Resource::<PtyResource>::from_raw(rep, true)))
            }
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[method]pty.write(self: pty, data: list<u8>) ->
    /// result<_, terminal-error>` — forward to the session
    /// behind its own lock. Missing rep is a `Closed` result,
    /// not a trap: the guest may have raced a `[resource-drop]`
    /// against a pending write from another task.
    #[method("[method]pty.write")]
    fn pty_write(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<PtyResource>,
        data: Vec<u8>,
    ) -> RuntimeResult<Result<(), TerminalError>> {
        let session = match self.session_for(self_.handle()) {
            Some(s) => s,
            None => return Ok(Err(TerminalError::Closed)),
        };
        let mut g = session.lock().unwrap();
        Ok(g.write(&data))
    }

    /// `[method]pty.read(self: pty) -> result<list<u8>,
    /// terminal-error>` — block on the session until data
    /// arrives or it closes.
    #[method("[method]pty.read")]
    fn pty_read(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<PtyResource>,
    ) -> RuntimeResult<Result<Vec<u8>, TerminalError>> {
        let session = match self.session_for(self_.handle()) {
            Some(s) => s,
            None => return Ok(Err(TerminalError::Closed)),
        };
        let mut g = session.lock().unwrap();
        Ok(g.read())
    }

    /// `[method]pty.resize(self: pty, cols: u16, rows: u16) ->
    /// result<_, terminal-error>` — ignore zero-dimension
    /// requests with `Io("invalid geometry")` rather than
    /// propagating to the backend, which might silently accept
    /// or panic depending on implementation.
    #[method("[method]pty.resize")]
    fn pty_resize(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<PtyResource>,
        cols: u16,
        rows: u16,
    ) -> RuntimeResult<Result<(), TerminalError>> {
        if cols == 0 || rows == 0 {
            return Ok(Err(TerminalError::Io(format!(
                "invalid geometry cols={cols} rows={rows}"
            ))));
        }
        let session = match self.session_for(self_.handle()) {
            Some(s) => s,
            None => return Ok(Err(TerminalError::Closed)),
        };
        let mut g = session.lock().unwrap();
        Ok(g.resize(cols, rows))
    }

    /// `[method]pty.close(self: pty)` — mark the session
    /// closed. Subsequent reads / writes / resizes return
    /// `Closed`; the side-table entry stays in place until
    /// `[resource-drop]pty` removes it.
    #[method("[method]pty.close")]
    fn pty_close(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<PtyResource>,
    ) -> RuntimeResult<()> {
        if let Some(session) = self.session_for(self_.handle()) {
            let mut g = session.lock().unwrap();
            g.close();
        }
        Ok(())
    }

    /// `[method]pty.wait(self: pty) -> result<s32,
    /// terminal-error>` — block until the subprocess exits,
    /// return its numeric exit code. Idempotent per the WIT
    /// contract; the session caches the code so a second
    /// call returns without re-blocking.
    #[method("[method]pty.wait")]
    fn pty_wait(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<PtyResource>,
    ) -> RuntimeResult<Result<i32, TerminalError>> {
        let session = match self.session_for(self_.handle()) {
            Some(s) => s,
            None => return Ok(Err(TerminalError::Closed)),
        };
        let mut g = session.lock().unwrap();
        Ok(g.wait())
    }

    /// `[resource-drop]pty(rep)` — release the side-table
    /// entry. Sending `close` here too so a guest that skipped
    /// an explicit close still tears the subprocess down.
    #[method("[resource-drop]pty")]
    fn pty_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<PtyResource>,
    ) -> RuntimeResult<()> {
        let entry = {
            let mut g = self.inner.lock().unwrap();
            g.sessions.remove(&rep.handle())
        };
        if let Some(entry) = entry {
            let mut g = entry.session.lock().unwrap();
            g.close();
        }
        Ok(())
    }
}

impl HostTerminalService {
    /// Fetch the per-rep session lock. Held for the duration of
    /// a single method call; different reps don't contend.
    fn session_for(&self, rep: u32) -> Option<Arc<Mutex<Box<dyn PtySession>>>> {
        let g = self.inner.lock().unwrap();
        g.sessions.get(&rep).map(|s| Arc::clone(&s.session))
    }
}

// ── Tests ──────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Mock backend. `spawn` bumps a counter and returns a
    /// scripted [`MockSession`]; `MockSession::read` returns the
    /// pre-loaded response until drained, then `Closed`.
    struct MockBackend {
        spawns: Arc<AtomicUsize>,
        response: Vec<u8>,
    }

    impl HostTerminalBackend for MockBackend {
        fn spawn(&self, _opts: SpawnOptions) -> Result<Box<dyn PtySession>, TerminalError> {
            self.spawns.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(MockSession {
                buf: self.response.clone(),
                closed: false,
                writes: Vec::new(),
            }))
        }
    }

    struct MockSession {
        buf: Vec<u8>,
        closed: bool,
        writes: Vec<Vec<u8>>,
    }

    impl PtySession for MockSession {
        fn write(&mut self, data: &[u8]) -> Result<(), TerminalError> {
            if self.closed {
                return Err(TerminalError::Closed);
            }
            self.writes.push(data.to_vec());
            Ok(())
        }
        fn read(&mut self) -> Result<Vec<u8>, TerminalError> {
            if self.closed {
                return Err(TerminalError::Closed);
            }
            if self.buf.is_empty() {
                self.closed = true;
                return Err(TerminalError::Closed);
            }
            Ok(std::mem::take(&mut self.buf))
        }
        fn resize(&mut self, _cols: u16, _rows: u16) -> Result<(), TerminalError> {
            if self.closed {
                Err(TerminalError::Closed)
            } else {
                Ok(())
            }
        }
        fn close(&mut self) {
            self.closed = true;
        }
        fn wait(&mut self) -> Result<i32, TerminalError> {
            if self.closed {
                Ok(0)
            } else {
                Err(TerminalError::Closed)
            }
        }
    }

    #[test]
    fn install_registers_the_interface() {
        let backend = MockBackend {
            spawns: Arc::new(AtomicUsize::new(0)),
            response: Vec::new(),
        };
        let handler = HostTerminalService::new(backend);
        let imports = handler.install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "handler must register under {INTERFACE_NAME}"
        );
    }

    #[test]
    fn install_matching_skips_when_component_lacks_the_import() {
        let component = compiled_with_imports(&["wasmos:host/other@0.1.0"]);
        let backend = MockBackend {
            spawns: Arc::new(AtomicUsize::new(0)),
            response: Vec::new(),
        };
        let (imports, report) = super::install_matching(HostImports::new(), &component, backend);
        assert!(
            !report.installed,
            "component doesn't import {INTERFACE_NAME} — handler must NOT install"
        );
        assert!(
            imports.get(INTERFACE_NAME).is_none(),
            "imports must not carry the interface"
        );
    }

    #[test]
    fn install_matching_installs_when_component_declares_the_import() {
        let component = compiled_with_imports(&[INTERFACE_NAME]);
        let backend = MockBackend {
            spawns: Arc::new(AtomicUsize::new(0)),
            response: Vec::new(),
        };
        let (imports, report) = super::install_matching(HostImports::new(), &component, backend);
        assert!(report.installed);
        assert!(imports.get(INTERFACE_NAME).is_some());
    }

    /// Mock `CompiledComponentImpl` — carries a caller-supplied
    /// list of imported instance names, enough to drive
    /// `install_matching`.
    struct MockCompiledComponent {
        imports: Vec<String>,
    }
    impl wasmos_runtime_api::component::CompiledComponentImpl for MockCompiledComponent {
        fn name(&self) -> &str {
            "mock"
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn imported_instance_names(&self) -> Vec<String> {
            self.imports.clone()
        }
    }

    fn compiled_with_imports(imports: &[&str]) -> wasmos_runtime_api::CompiledComponent {
        wasmos_runtime_api::CompiledComponent::from_impl(std::sync::Arc::new(
            MockCompiledComponent {
                imports: imports.iter().map(|s| (*s).to_string()).collect(),
            },
        ))
    }
}
