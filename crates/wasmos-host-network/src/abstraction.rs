//! ADR-0029 abstraction-side satisfier for
//! `wasmos:host/network@0.1.0`.
//!
//! Wraps a [`crate::NetworkBackend`] and exposes it as a
//! [`wasmos_runtime_api::SyncHostCall`] handler installed on the
//! consumer's [`HostImports`]. Same shape as
//! `wasmos-artifact-service-host` + `wasmos-host-terminal`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeResult,
};

use crate::{NetworkBackend, NetworkConnection, NetworkError};

/// Canonical interface name the guest imports and this handler
/// registers under.
pub const INTERFACE_NAME: &str = "wasmos:host/network@0.1.0";

// ── Resource marker + side-table state ─────────────────────────────

/// `HostResourceType` marker for the WIT `connection` resource.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasmos:host/network", name = "connection")]
pub struct ConnectionResource;

struct ConnectionState {
    connection: Arc<Mutex<Box<dyn NetworkConnection>>>,
}

struct HostNetworkInner {
    backend: Arc<dyn NetworkBackend>,
    next_rep: u32,
    connections: HashMap<u32, ConnectionState>,
}

// ── Handler ────────────────────────────────────────────────────────

/// The abstraction-side host that satisfies [`INTERFACE_NAME`].
/// Owns the backend + the per-instance side table of live
/// connections. `Send + Sync` because
/// [`wasmos_runtime_api::SyncHostCall`] requires it.
pub struct HostNetworkService {
    inner: Mutex<HostNetworkInner>,
}

impl HostNetworkService {
    /// Wrap `backend` in a fresh handler. Each handler owns
    /// its own side table — one per instantiation.
    pub fn new(backend: impl NetworkBackend + 'static) -> Self {
        Self {
            inner: Mutex::new(HostNetworkInner {
                backend: Arc::new(backend),
                next_rep: 1,
                connections: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }

    fn connection_for(&self, rep: u32) -> Option<Arc<Mutex<Box<dyn NetworkConnection>>>> {
        let g = self.inner.lock().unwrap();
        g.connections
            .get(&rep)
            .map(|s| Arc::clone(&s.connection))
    }
}

/// Report of what [`install_matching`] actually installed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkServiceInstallation {
    /// Whether the caller's component imports
    /// [`INTERFACE_NAME`] and this call therefore installed
    /// [`HostNetworkService`].
    pub installed: bool,
}

/// Install the [`HostNetworkService`] handler only when the
/// caller's [`CompiledComponent`](wasmos_runtime_api::CompiledComponent)
/// actually imports [`INTERFACE_NAME`].
#[must_use]
pub fn install_matching(
    imports: HostImports,
    component: &wasmos_runtime_api::CompiledComponent,
    backend: impl NetworkBackend + 'static,
) -> (HostImports, NetworkServiceInstallation) {
    let names = component.imported_instance_names();
    let needed = names.iter().any(|n| n == INTERFACE_NAME);
    if needed {
        let handler = HostNetworkService::new(backend);
        (
            handler.install_on(imports),
            NetworkServiceInstallation { installed: true },
        )
    } else {
        (imports, NetworkServiceInstallation { installed: false })
    }
}

#[host_iface(sync)]
impl HostNetworkService {
    /// `connect(peer, protocol) -> result<connection,
    /// network-error>` — resolve `peer` through the backend,
    /// allocate a fresh [`ConnectionResource`] rep, stash the
    /// connection, hand the guest a handle.
    fn connect(
        &self,
        _ctx: &mut HostCallContext<'_>,
        peer: String,
        protocol: String,
    ) -> RuntimeResult<Result<Resource<ConnectionResource>, NetworkError>> {
        let backend = {
            let g = self.inner.lock().unwrap();
            Arc::clone(&g.backend)
        };
        match backend.connect(&peer, &protocol) {
            Ok(connection) => {
                let mut g = self.inner.lock().unwrap();
                let rep = g.next_rep;
                g.next_rep = g.next_rep.wrapping_add(1);
                g.connections.insert(
                    rep,
                    ConnectionState {
                        connection: Arc::new(Mutex::new(connection)),
                    },
                );
                Ok(Ok(Resource::<ConnectionResource>::from_raw(rep, true)))
            }
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[method]connection.send(self, data: list<u8>) ->
    /// result<_, network-error>` — forward to the connection
    /// behind its own lock.
    #[method("[method]connection.send")]
    fn connection_send(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ConnectionResource>,
        data: Vec<u8>,
    ) -> RuntimeResult<Result<(), NetworkError>> {
        let connection = match self.connection_for(self_.handle()) {
            Some(c) => c,
            None => return Ok(Err(NetworkError::Closed)),
        };
        let mut g = connection.lock().unwrap();
        Ok(g.send(&data))
    }

    /// `[method]connection.recv(self) -> result<list<u8>,
    /// network-error>` — block on the connection until data
    /// arrives or it closes.
    #[method("[method]connection.recv")]
    fn connection_recv(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ConnectionResource>,
    ) -> RuntimeResult<Result<Vec<u8>, NetworkError>> {
        let connection = match self.connection_for(self_.handle()) {
            Some(c) => c,
            None => return Ok(Err(NetworkError::Closed)),
        };
        let mut g = connection.lock().unwrap();
        Ok(g.recv())
    }

    /// `[method]connection.close(self)` — mark the connection
    /// closed. Subsequent send/recv return `Closed`; the
    /// side-table entry stays until `[resource-drop]connection`
    /// removes it.
    #[method("[method]connection.close")]
    fn connection_close(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ConnectionResource>,
    ) -> RuntimeResult<()> {
        if let Some(connection) = self.connection_for(self_.handle()) {
            let mut g = connection.lock().unwrap();
            g.close();
        }
        Ok(())
    }

    /// `[resource-drop]connection(rep)` — release the side-
    /// table entry. Sends `close` too so a guest that skipped
    /// an explicit close still tears the connection down.
    #[method("[resource-drop]connection")]
    fn connection_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<ConnectionResource>,
    ) -> RuntimeResult<()> {
        let entry = {
            let mut g = self.inner.lock().unwrap();
            g.connections.remove(&rep.handle())
        };
        if let Some(entry) = entry {
            let mut g = entry.connection.lock().unwrap();
            g.close();
        }
        Ok(())
    }
}

// ── Tests ──────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LoopbackBackend;

    #[test]
    fn install_registers_the_interface() {
        let handler = HostNetworkService::new(LoopbackBackend::new());
        let imports = handler.install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "handler must register under {INTERFACE_NAME}"
        );
    }

    #[test]
    fn install_matching_skips_when_component_lacks_the_import() {
        let component = compiled_with_imports(&["wasmos:host/other@0.1.0"]);
        let (imports, report) =
            super::install_matching(HostImports::new(), &component, LoopbackBackend::new());
        assert!(!report.installed);
        assert!(imports.get(INTERFACE_NAME).is_none());
    }

    #[test]
    fn install_matching_installs_when_component_declares_the_import() {
        let component = compiled_with_imports(&[INTERFACE_NAME]);
        let (imports, report) =
            super::install_matching(HostImports::new(), &component, LoopbackBackend::new());
        assert!(report.installed);
        assert!(imports.get(INTERFACE_NAME).is_some());
    }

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
        wasmos_runtime_api::CompiledComponent::from_impl(Arc::new(MockCompiledComponent {
            imports: imports.iter().map(|s| (*s).to_string()).collect(),
        }))
    }
}
