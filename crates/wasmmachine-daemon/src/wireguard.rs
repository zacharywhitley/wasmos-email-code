//! WireGuard tunnel manager for daemon peering.

use crate::config::{WireguardSection, PeerSection};
use wireguard_core::{Tunnel, TunnResult, AllowedIp};
use tokio::net::UdpSocket;

/// Run the WireGuard tunnel event loop.
///
/// Listens for encrypted UDP packets, decapsulates them through the
/// tunnel, and routes the inner packets to the daemon's internal
/// transport handlers.
pub async fn run_wireguard(config: WireguardSection, peers: Vec<PeerSection>) {
    // Resolve private key
    let private_key = match resolve_private_key(&config.private_key_ref) {
        Ok(k) => k,
        Err(e) => {
            tracing::error!("wireguard: cannot resolve private key: {}", e);
            return;
        }
    };

    let tunnel = Tunnel::new(private_key);
    tracing::info!(
        "wireguard: tunnel created (pubkey={})",
        hex::encode(&tunnel.public_key()),
    );

    // Add configured peers
    for peer in &peers {
        let pub_bytes = match hex::decode(&peer.public_key) {
            Ok(b) if b.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&b);
                arr
            }
            _ => {
                tracing::warn!("wireguard: skipping peer {} — invalid public key", peer.id);
                continue;
            }
        };

        let allowed_ips: Vec<AllowedIp> = peer.allowed_ips.iter()
            .filter_map(|cidr| parse_cidr(cidr))
            .collect();

        match tunnel.add_peer(
            pub_bytes,
            None,
            allowed_ips,
            peer.endpoint.as_deref(),
            peer.persistent_keepalive,
        ) {
            Ok(idx) => tracing::info!("wireguard: peer {} added (idx={})", peer.id, idx),
            Err(e) => tracing::warn!("wireguard: peer {} failed: {}", peer.id, e),
        }
    }

    // Bind UDP socket
    let bind_addr = format!("0.0.0.0:{}", config.listen_port);
    let socket = match UdpSocket::bind(&bind_addr).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("wireguard: cannot bind {}: {}", bind_addr, e);
            return;
        }
    };
    tracing::info!("wireguard: listening on {}", bind_addr);

    let mut buf = [0u8; 65536];
    let mut tick_interval = tokio::time::interval(std::time::Duration::from_secs(1));

    loop {
        tokio::select! {
            result = socket.recv_from(&mut buf) => {
                match result {
                    Ok((n, _src)) => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default().as_secs();
                        tunnel.set_time(now);

                        match tunnel.handle_incoming(&buf[..n]) {
                            TunnResult::WriteToTunnel(decrypted) => {
                                // Inner IP packet from peer — this is daemon control traffic
                                tracing::debug!("wireguard: received {} byte inner packet", decrypted.len());
                                // TODO: route to internal HTTP handler
                            }
                            TunnResult::WriteToNetwork(response) => {
                                let _ = socket.send_to(&response, _src).await;
                            }
                            TunnResult::Done => {}
                            TunnResult::Err(e) => {
                                tracing::debug!("wireguard: incoming error: {}", e);
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("wireguard: recv error: {}", e);
                    }
                }
            }
            _ = tick_interval.tick() => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default().as_secs();
                tunnel.set_time(now);

                loop {
                    match tunnel.tick() {
                        TunnResult::WriteToNetwork(packet) => {
                            // Send keepalive/handshake to peer endpoint
                            // For now, broadcast to first peer's endpoint
                            for peer in &peers {
                                if let Some(ref ep) = peer.endpoint {
                                    if let Ok(addr) = ep.parse::<std::net::SocketAddr>() {
                                        let _ = socket.send_to(&packet, addr).await;
                                    }
                                }
                            }
                        }
                        TunnResult::Done => break,
                        _ => break,
                    }
                }
            }
        }
    }
}

fn resolve_private_key(key_ref: &str) -> Result<[u8; 32], String> {
    let value = if let Some(env_name) = key_ref.strip_prefix("env://") {
        std::env::var(env_name).map_err(|_| format!("env var {} not set", env_name))?
    } else if let Some(path) = key_ref.strip_prefix("file://") {
        std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {}", path, e))?
            .trim().to_string()
    } else {
        key_ref.to_string()
    };

    let bytes = hex::decode(value.trim()).map_err(|e| format!("invalid hex: {}", e))?;
    if bytes.len() != 32 {
        return Err(format!("key must be 32 bytes, got {}", bytes.len()));
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&bytes);
    Ok(arr)
}

fn parse_cidr(cidr: &str) -> Option<AllowedIp> {
    let (addr_str, prefix_str) = cidr.split_once('/')?;
    let prefix_len: u8 = prefix_str.parse().ok()?;
    let parts: Vec<u8> = addr_str.split('.').filter_map(|o| o.parse().ok()).collect();
    if parts.len() != 4 { return None; }
    Some(AllowedIp { addr: parts, prefix_len })
}

// hex encode/decode helpers (avoid adding a full hex crate)
mod hex {
    pub fn decode(s: &str) -> Result<Vec<u8>, String> {
        let s = s.trim();
        if s.len() % 2 != 0 {
            return Err("odd-length hex string".into());
        }
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i+2], 16).map_err(|e| e.to_string()))
            .collect()
    }

    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }
}
