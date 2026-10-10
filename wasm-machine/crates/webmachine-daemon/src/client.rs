//! CLI client — talks to the running daemon via HTTP.

use crate::config::DaemonConfig;
use std::path::Path;

fn base_url(config: &DaemonConfig) -> String {
    format!("http://{}", config.daemon.listen)
}

pub async fn daemon_status(config: &DaemonConfig) {
    match reqwest::get(format!("{}/daemon/status", base_url(config))).await {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("cannot reach daemon: {}", e),
    }
}

pub async fn machine_start(config: &DaemonConfig, spec_path: &Path) {
    let spec_str = match std::fs::read_to_string(spec_path) {
        Ok(s) => s,
        Err(e) => { eprintln!("cannot read spec: {}", e); return; }
    };

    let spec: webmachine_types::machine::MachineSpec = match serde_json::from_str(&spec_str) {
        Ok(s) => s,
        Err(e) => { eprintln!("invalid spec JSON: {}", e); return; }
    };

    let req = webmachine_types::admission::StartRequest {
        spec,
        restore_from: None,
        target: None,
    };

    let client = reqwest::Client::new();
    match client.post(format!("{}/machines", base_url(config)))
        .json(&req)
        .send().await
    {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("error: {}", e),
    }
}

pub async fn machine_stop(config: &DaemonConfig, id: &str) {
    let client = reqwest::Client::new();
    match client.delete(format!("{}/machines/{}", base_url(config), id))
        .send().await
    {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("error: {}", e),
    }
}

pub async fn machine_list(config: &DaemonConfig) {
    match reqwest::get(format!("{}/machines", base_url(config))).await {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("cannot reach daemon: {}", e),
    }
}

pub async fn machine_status(config: &DaemonConfig, id: &str) {
    match reqwest::get(format!("{}/machines/{}", base_url(config), id)).await {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("cannot reach daemon: {}", e),
    }
}

pub async fn transport(config: &DaemonConfig, machine: &str, to: &str, mode: &str) {
    println!("transport {} -> {} (mode: {})", machine, to, mode);
    println!("(transport requires both daemons running — use `webmachine daemon start` on both hosts)");
    // In a full implementation, this:
    // 1. Resolves the target daemon from wm:// URL
    // 2. Calls POST /transport/negotiate on the target
    // 3. Pushes missing blobs
    // 4. Calls POST /transport/admit on the target
    let _ = (config, machine, to, mode);
}

pub async fn cache_list(config: &DaemonConfig) {
    match reqwest::get(format!("{}/cache", base_url(config))).await {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("cannot reach daemon: {}", e),
    }
}

pub async fn cache_status(config: &DaemonConfig) {
    cache_list(config).await;
}

pub async fn peer_add(config: &DaemonConfig, name: &str, wg_pubkey: &str, endpoint: &str, allowed_ip: &str) {
    let peer = crate::peers::DaemonPeer {
        id: name.into(),
        wg_public_key: wg_pubkey.into(),
        wg_address: Some(allowed_ip.into()),
        endpoint: Some(endpoint.into()),
        allowed_ips: vec![allowed_ip.into()],
        control_endpoint: None,
        last_seen_ms: 0,
    };

    let client = reqwest::Client::new();
    match client.post(format!("{}/peers", base_url(config)))
        .json(&peer)
        .send().await
    {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("error: {}", e),
    }
}

pub async fn peer_list(config: &DaemonConfig) {
    match reqwest::get(format!("{}/peers", base_url(config))).await {
        Ok(resp) => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&body).unwrap_or_default());
        }
        Err(e) => eprintln!("cannot reach daemon: {}", e),
    }
}

pub async fn peer_remove(config: &DaemonConfig, name: &str) {
    println!("removing peer: {} (not yet implemented via API)", name);
    let _ = config;
}
