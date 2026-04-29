//! Placement controller — selects which execd host runs a machine.

use wasmmachine_types::execution::{ExecutionRequest, HostCapacity};

/// Tracks execution hosts and their capacity.
pub struct PlacementController {
    hosts: Vec<HostRecord>,
}

struct HostRecord {
    id: String,
    endpoint: String,
    capacity: Option<HostCapacity>,
    last_seen_ms: u64,
}

impl PlacementController {
    pub fn new() -> Self {
        Self { hosts: Vec::new() }
    }

    /// Register an execution host.
    pub fn register_host(&mut self, id: &str, endpoint: &str) {
        if !self.hosts.iter().any(|h| h.id == id) {
            self.hosts.push(HostRecord {
                id: id.into(),
                endpoint: endpoint.into(),
                capacity: None,
                last_seen_ms: now_ms(),
            });
        }
    }

    /// Update host capacity (reported by execd).
    pub fn update_capacity(&mut self, host_id: &str, capacity: HostCapacity) {
        if let Some(h) = self.hosts.iter_mut().find(|h| h.id == host_id) {
            h.capacity = Some(capacity);
            h.last_seen_ms = now_ms();
        }
    }

    /// Select the best host for an execution request.
    pub fn select_host(&self, _req: &ExecutionRequest) -> Option<(String, String)> {
        // Simple strategy: pick the host with most available memory
        self.hosts.iter()
            .filter(|h| h.capacity.as_ref().map(|c| c.active_cells < c.max_cells).unwrap_or(true))
            .max_by_key(|h| h.capacity.as_ref().map(|c| c.available_memory_bytes).unwrap_or(0))
            .map(|h| (h.id.clone(), h.endpoint.clone()))
    }

    /// List all known hosts.
    pub fn list_hosts(&self) -> Vec<(&str, &str, Option<&HostCapacity>)> {
        self.hosts.iter().map(|h| (h.id.as_str(), h.endpoint.as_str(), h.capacity.as_ref())).collect()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
