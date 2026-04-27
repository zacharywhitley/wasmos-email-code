//! Daemon peer registry.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::config::PeerSection;

/// A known daemon peer.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DaemonPeer {
    pub id: String,
    pub wg_public_key: String,
    pub wg_address: Option<String>,
    pub endpoint: Option<String>,
    pub allowed_ips: Vec<String>,
    pub control_endpoint: Option<String>,
    pub last_seen_ms: u64,
}

/// Registry of known daemon peers.
pub struct PeerRegistry {
    peers: HashMap<String, DaemonPeer>,
    persist_path: PathBuf,
}

impl PeerRegistry {
    pub fn new(persist_path: PathBuf, initial_peers: &[PeerSection]) -> Self {
        let mut peers = HashMap::new();

        // Load persisted peers
        if let Ok(data) = std::fs::read_to_string(&persist_path) {
            if let Ok(loaded) = serde_json::from_str::<HashMap<String, DaemonPeer>>(&data) {
                peers = loaded;
            }
        }

        // Merge config peers
        for p in initial_peers {
            peers.entry(p.id.clone()).or_insert_with(|| DaemonPeer {
                id: p.id.clone(),
                wg_public_key: p.public_key.clone(),
                wg_address: p.allowed_ips.first().cloned(),
                endpoint: p.endpoint.clone(),
                allowed_ips: p.allowed_ips.clone(),
                control_endpoint: None,
                last_seen_ms: 0,
            });
        }

        Self { peers, persist_path }
    }

    pub fn add(&mut self, peer: DaemonPeer) {
        self.peers.insert(peer.id.clone(), peer);
        self.persist();
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let removed = self.peers.remove(id).is_some();
        if removed { self.persist(); }
        removed
    }

    pub fn get(&self, id: &str) -> Option<&DaemonPeer> {
        self.peers.get(id)
    }

    pub fn list(&self) -> Vec<&DaemonPeer> {
        self.peers.values().collect()
    }

    fn persist(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.peers) {
            let _ = std::fs::write(&self.persist_path, json);
        }
    }
}
