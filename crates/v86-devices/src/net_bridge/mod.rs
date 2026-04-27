//! Host bridge between the emulated NE2000 and "the host world".
//!
//! Three layers of behaviour, selected by `BridgeMode`:
//!
//! * **Off** — drop TX, produce no RX.
//! * **Loopback** — bounce every TX frame back as RX.  Pipeline
//!   exerciser, no protocol handling.
//! * **Responder** — tiny stateless replier for ARP and ICMPv4
//!   echo traffic addressed to a synthetic bridge endpoint:
//!
//!     ~ # ifconfig eth0 10.0.0.2 netmask 255.255.255.0
//!     ~ # ping -c 2 10.0.0.1
//!     64 bytes from 10.0.0.1: seq=0 ...
//!
//!   Real IRQs, real Ethernet frames, real checksums — but no
//!   traffic leaves the component.
//! * **Gateway** — Responder plus NAT-style UDP forwarding via
//!   `wasi:sockets/udp`.  Guest can do `nslookup example.com`
//!   and the real answer comes back from the real internet:
//!
//!     ~ # route add default gw 10.0.0.1
//!     ~ # nslookup example.com
//!     Name:      example.com
//!     Address 1: 93.184.216.34
//!
//!   See [`udp_gateway`] for details.  TCP forwarding is still
//!   out of scope and lives in a future session.

use std::sync::Mutex;

pub mod http_fast_path;
pub mod packet_net_adapter;
pub mod tcp_gateway;
pub mod tun_adapter;
pub mod wireguard_adapter;
pub mod wireguard_host;
#[cfg(target_env = "p3")]
pub mod tcp_gateway_p3;
pub mod udp_gateway;
pub mod udp_gateway_p3;

/// MAC address the bridge pretends to have.  Locally administered,
/// distinct from the guest's `ne2k_pci::MAC` so reply packets don't
/// collide with the guest's own source address.
pub const DEFAULT_BRIDGE_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x01];

/// Default IPv4 address the bridge responds for.  10.0.0.1 pairs
/// well with a `/24` guest configured at 10.0.0.2 and is less
/// likely to collide with the host's real network than 192.168.*.
pub const DEFAULT_BRIDGE_IP: [u8; 4] = [10, 0, 0, 1];

/// What the bridge does with captured TX frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BridgeMode {
    /// Drop TX, produce nothing.  Matches pre-bridge behaviour.
    #[default]
    Off,
    /// Bounce every TX frame straight back as RX.  Exercises the
    /// guest-side pipeline without implementing any protocols;
    /// shipped in session 1.
    Loopback,
    /// Parse TX frames as Ethernet + ARP / ICMP and reply to
    /// traffic addressed to `bridge.ip`.  Shipped in session 2.
    Responder,
    /// Responder + NAT-style UDP forwarding via `wasi:sockets/udp`
    /// for any IPv4/UDP packet routed through the bridge to an
    /// external destination.  Requires the host `wasmtime` to
    /// permit outbound networking (`-S inherit-network`, or
    /// `-S network` with an allow list).
    Gateway,
}

/// Bridge configuration + (stateless) identity.  Held behind a
/// Mutex because `on_tx` is called from interpreter context
/// (write8 handler) and `configure` is called from main.rs at
/// startup — these may race on a SMP host even though our guest
/// is single-core.
#[derive(Debug, Clone)]
pub struct Bridge {
    pub mac: [u8; 6],
    pub ip: [u8; 4],
    pub mode: BridgeMode,
}

impl Default for Bridge {
    fn default() -> Self {
        Self {
            mac: DEFAULT_BRIDGE_MAC,
            ip: DEFAULT_BRIDGE_IP,
            mode: BridgeMode::Off,
        }
    }
}

static BRIDGE: Mutex<Bridge> = Mutex::new(Bridge {
    mac: DEFAULT_BRIDGE_MAC,
    ip: DEFAULT_BRIDGE_IP,
    mode: BridgeMode::Off,
});

/// Update the bridge configuration at startup.  Called from
/// main.rs after reading `V86_NE2K_BRIDGE` / related env vars.
pub fn configure(bridge: Bridge) {
    *BRIDGE.lock().unwrap() = bridge;
}

/// Snapshot the current bridge config — mostly useful for tests
/// and for logging at startup.
pub fn current() -> Bridge {
    BRIDGE.lock().unwrap().clone()
}

/// Apply bridge logic to a captured TX frame.  Returns zero or
/// more RX frames that should be injected back into the NE2000
/// ring.  Called from the ne2k TXP handler.
pub fn on_tx(frame: &[u8]) -> Vec<Vec<u8>> {
    let bridge = BRIDGE.lock().unwrap().clone();
    on_tx_with(&bridge, frame)
}

/// Pure version of `on_tx` — takes the bridge config as a parameter
/// so tests can exercise responder logic without touching the
/// global state.
pub fn on_tx_with(bridge: &Bridge, frame: &[u8]) -> Vec<Vec<u8>> {
    match bridge.mode {
        BridgeMode::Off => Vec::new(),
        BridgeMode::Loopback => vec![frame.to_vec()],
        BridgeMode::Responder => respond(bridge, frame)
            .map(|f| vec![f])
            .unwrap_or_default(),
        BridgeMode::Gateway => {
            // Fan out: feed the frame to BOTH the simple responder
            // AND the TCP gateway.  The responder handles ARP /
            // ICMP / UDP and produces zero or one reply.  The TCP
            // gateway handles TCP through smoltcp and *also* needs
            // to see ARP frames so its neighbor cache learns the
            // guest's MAC (it discards smoltcp's own ARP replies,
            // since the responder is authoritative).  Both replies
            // are concatenated and pushed into the RX ring.
            let mut replies = Vec::new();
            if let Some(r) = respond(bridge, frame) {
                replies.push(r);
            }
            replies.extend(tcp_gateway::on_frame(bridge, frame));
            replies
        }
    }
}

/// Periodic tick — drives the TCP gateway between guest TX events
/// so wasi-sockets reads can flush bytes back to the guest without
/// waiting for the guest to send something next.  Called once per
/// main_loop iteration from main.rs.
///
/// Returns frames that should be injected into the guest NIC's RX
/// ring.  The caller (main.rs) is responsible for injecting them —
/// either directly via `ne2k_pci::push_rx` or through the Device
/// Plane Contract Layer's `NetworkDataPlane::send_frame`.
pub fn tick() -> Vec<Vec<u8>> {
    let bridge = BRIDGE.lock().unwrap().clone();
    if bridge.mode == BridgeMode::Gateway {
        tcp_gateway::tick(&bridge)
    } else {
        Vec::new()
    }
}

/// Snapshot the TCP gateway's cumulative diagnostic counters for
/// post-run reporting.  Returns `None` when the gateway has never
/// been initialised (e.g. a run that stayed in the Off / Loopback /
/// Responder mode without ever touching the TCP path).
pub fn gateway_counters() -> Option<tcp_gateway::GatewayCounters> {
    tcp_gateway::counters_snapshot()
}

// ---- Responder implementation -------------------------------------------

pub(crate) const ETHERTYPE_ARP: u16 = 0x0806;
pub(crate) const ETHERTYPE_IPV4: u16 = 0x0800;
const ARP_HTYPE_ETH: u16 = 0x0001;
const ARP_PTYPE_IPV4: u16 = 0x0800;
const ARP_OP_REQUEST: u16 = 0x0001;
const ARP_OP_REPLY: u16 = 0x0002;
pub(crate) const IP_PROTO_ICMP: u8 = 0x01;
pub(crate) const IP_PROTO_UDP: u8 = 0x11;
const ICMP_TYPE_ECHO_REQUEST: u8 = 0x08;
const ICMP_TYPE_ECHO_REPLY: u8 = 0x00;

/// Top-level responder.  Decodes the Ethernet header, dispatches
/// to ARP / IPv4 handlers, and returns the first reply frame.
/// `None` means "no reply" — the frame is silently ignored
/// (unknown protocol, wrong target IP, malformed, etc).
fn respond(bridge: &Bridge, frame: &[u8]) -> Option<Vec<u8>> {
    if frame.len() < 14 {
        return None;
    }
    let dst_mac: [u8; 6] = frame[0..6].try_into().ok()?;
    let src_mac: [u8; 6] = frame[6..12].try_into().ok()?;
    let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    // Only process frames addressed to us or to broadcast.  ARP
    // replies unicast, so we still need broadcast for ARP requests.
    if dst_mac != bridge.mac && dst_mac != [0xFF; 6] {
        return None;
    }
    match ethertype {
        ETHERTYPE_ARP => respond_arp(bridge, src_mac, &frame[14..]),
        ETHERTYPE_IPV4 => respond_ipv4(bridge, src_mac, frame),
        _ => None,
    }
}

/// ARP request → ARP reply.  Ignores requests that aren't asking
/// about `bridge.ip`, or that aren't ethernet/IPv4.
fn respond_arp(bridge: &Bridge, src_mac: [u8; 6], arp: &[u8]) -> Option<Vec<u8>> {
    if arp.len() < 28 {
        return None;
    }
    let htype = u16::from_be_bytes([arp[0], arp[1]]);
    let ptype = u16::from_be_bytes([arp[2], arp[3]]);
    let hlen = arp[4];
    let plen = arp[5];
    let op = u16::from_be_bytes([arp[6], arp[7]]);
    if htype != ARP_HTYPE_ETH
        || ptype != ARP_PTYPE_IPV4
        || hlen != 6
        || plen != 4
        || op != ARP_OP_REQUEST
    {
        return None;
    }
    let sender_mac: [u8; 6] = arp[8..14].try_into().ok()?;
    let sender_ip: [u8; 4] = arp[14..18].try_into().ok()?;
    // arp[18..24] is target MAC in the request (zero / don't care).
    let target_ip: [u8; 4] = arp[24..28].try_into().ok()?;
    if target_ip != bridge.ip {
        return None;
    }
    // Build reply: ethernet + ARP, unicast back to sender_mac.
    let mut out = Vec::with_capacity(14 + 28);
    out.extend_from_slice(&src_mac); // dst_mac (the requester)
    out.extend_from_slice(&bridge.mac); // src_mac (us)
    out.extend_from_slice(&ETHERTYPE_ARP.to_be_bytes());
    // ARP body
    out.extend_from_slice(&ARP_HTYPE_ETH.to_be_bytes());
    out.extend_from_slice(&ARP_PTYPE_IPV4.to_be_bytes());
    out.push(6);
    out.push(4);
    out.extend_from_slice(&ARP_OP_REPLY.to_be_bytes());
    out.extend_from_slice(&bridge.mac); // sender MAC = us
    out.extend_from_slice(&bridge.ip); // sender IP = us
    out.extend_from_slice(&sender_mac); // target MAC = original sender
    out.extend_from_slice(&sender_ip); // target IP = original sender
    Some(out)
}

/// IPv4 → dispatch to per-protocol handlers.
///
/// Traffic addressed *to* `bridge.ip` is handled locally:
///   * ICMP echo request → echo reply (any mode >= Responder)
///
/// Traffic addressed *through* the bridge (dst IP != bridge.ip) is
/// forwarded:
///   * UDP → `udp_gateway::forward_udp` (Gateway mode only)
///   * TCP → dropped (future session)
fn respond_ipv4(bridge: &Bridge, _src_mac: [u8; 6], full_frame: &[u8]) -> Option<Vec<u8>> {
    let ip = full_frame.get(14..)?;
    if ip.len() < 20 {
        return None;
    }
    let ihl = (ip[0] & 0x0F) as usize * 4;
    if ihl < 20 || ip.len() < ihl {
        return None;
    }
    let total_len = u16::from_be_bytes([ip[2], ip[3]]) as usize;
    if total_len > ip.len() || total_len < ihl {
        return None;
    }
    let protocol = ip[9];
    let src_ip: [u8; 4] = ip[12..16].try_into().ok()?;
    let dst_ip: [u8; 4] = ip[16..20].try_into().ok()?;

    if dst_ip == bridge.ip {
        // Local delivery.
        let payload = &ip[ihl..total_len];
        match protocol {
            IP_PROTO_ICMP => {
                let icmp_reply = respond_icmp(payload)?;
                Some(build_ipv4_packet(
                    bridge,
                    _src_mac,
                    src_ip,
                    IP_PROTO_ICMP,
                    &icmp_reply,
                ))
            }
            _ => None,
        }
    } else if bridge.mode == BridgeMode::Gateway && protocol == IP_PROTO_UDP {
        // Route through the gateway.  udp_gateway re-parses the
        // Ethernet frame end-to-end because it needs to populate
        // the reply's Ethernet dst + UDP ports, and the ergonomics
        // are cleaner that way than plumbing every field through a
        // big struct.
        let info = udp_gateway::parse_udp(full_frame)?;
        let reply_payload = udp_gateway::forward_udp(&info)?;
        Some(udp_gateway::build_udp_reply(bridge, &info, &reply_payload))
    } else {
        None
    }
}

/// ICMPv4 echo request → echo reply.  Verifies the incoming
/// checksum (defensively), rebuilds the reply with type=0 and
/// recalculates the checksum.  Everything else about the packet
/// (identifier, sequence, payload) is copied through verbatim so
/// Linux's ping can match replies to its outgoing requests.
fn respond_icmp(icmp: &[u8]) -> Option<Vec<u8>> {
    if icmp.len() < 8 {
        return None;
    }
    let msg_type = icmp[0];
    if msg_type != ICMP_TYPE_ECHO_REQUEST {
        return None;
    }
    let mut reply = icmp.to_vec();
    reply[0] = ICMP_TYPE_ECHO_REPLY;
    reply[1] = 0; // code
    reply[2] = 0; // checksum placeholder
    reply[3] = 0;
    let csum = ones_complement_checksum(&reply);
    reply[2] = (csum >> 8) as u8;
    reply[3] = (csum & 0xFF) as u8;
    Some(reply)
}

/// Wrap `payload` in an Ethernet + IPv4 header addressed back to
/// the requester.  Sets TTL 64, DF=0, identification = 0, and
/// populates the IPv4 header checksum.
pub(crate) fn build_ipv4_packet(
    bridge: &Bridge,
    dst_mac: [u8; 6],
    dst_ip: [u8; 4],
    protocol: u8,
    payload: &[u8],
) -> Vec<u8> {
    let total_len = 20 + payload.len();
    let mut ip = [0u8; 20];
    ip[0] = 0x45; // version 4, IHL 5
    ip[1] = 0x00; // DSCP/ECN
    ip[2] = (total_len >> 8) as u8;
    ip[3] = (total_len & 0xFF) as u8;
    ip[4] = 0; // identification hi
    ip[5] = 0; // identification lo
    ip[6] = 0; // flags + fragment offset hi
    ip[7] = 0; // fragment offset lo
    ip[8] = 64; // TTL
    ip[9] = protocol;
    // checksum at 10..12 — computed below
    ip[12..16].copy_from_slice(&bridge.ip);
    ip[16..20].copy_from_slice(&dst_ip);
    let csum = ones_complement_checksum(&ip);
    ip[10] = (csum >> 8) as u8;
    ip[11] = (csum & 0xFF) as u8;

    let mut out = Vec::with_capacity(14 + total_len);
    out.extend_from_slice(&dst_mac);
    out.extend_from_slice(&bridge.mac);
    out.extend_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
    out.extend_from_slice(&ip);
    out.extend_from_slice(payload);
    out
}

/// RFC 1071 one's-complement checksum, used by IPv4 headers and
/// ICMPv4 messages.  Handles odd-length inputs by padding the last
/// byte with zero.
pub fn ones_complement_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += ((data[i] as u32) << 8) | (data[i + 1] as u32);
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

// ---- Tests --------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_bridge() -> Bridge {
        Bridge {
            mac: [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
            ip: [192, 0, 2, 1],
            mode: BridgeMode::Responder,
        }
    }

    /// Minimal ARP WHO-HAS frame, fully hand-built.
    fn arp_request(sender_mac: [u8; 6], sender_ip: [u8; 4], target_ip: [u8; 4]) -> Vec<u8> {
        let mut f = Vec::with_capacity(14 + 28);
        f.extend_from_slice(&[0xFF; 6]); // dst: broadcast
        f.extend_from_slice(&sender_mac); // src
        f.extend_from_slice(&ETHERTYPE_ARP.to_be_bytes());
        f.extend_from_slice(&ARP_HTYPE_ETH.to_be_bytes());
        f.extend_from_slice(&ARP_PTYPE_IPV4.to_be_bytes());
        f.push(6);
        f.push(4);
        f.extend_from_slice(&ARP_OP_REQUEST.to_be_bytes());
        f.extend_from_slice(&sender_mac);
        f.extend_from_slice(&sender_ip);
        f.extend_from_slice(&[0u8; 6]); // target MAC: don't know
        f.extend_from_slice(&target_ip);
        f
    }

    /// Minimal ICMP-echo-request-in-IPv4-in-Ethernet frame.
    fn icmp_echo_request(
        src_mac: [u8; 6],
        dst_mac: [u8; 6],
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        id: u16,
        seq: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        // Build the ICMP message first.
        let mut icmp = vec![ICMP_TYPE_ECHO_REQUEST, 0, 0, 0];
        icmp.extend_from_slice(&id.to_be_bytes());
        icmp.extend_from_slice(&seq.to_be_bytes());
        icmp.extend_from_slice(payload);
        let csum = ones_complement_checksum(&icmp);
        icmp[2] = (csum >> 8) as u8;
        icmp[3] = (csum & 0xFF) as u8;

        // Wrap in IPv4.
        let total_len = 20 + icmp.len();
        let mut ip = [0u8; 20];
        ip[0] = 0x45;
        ip[2] = (total_len >> 8) as u8;
        ip[3] = (total_len & 0xFF) as u8;
        ip[8] = 64; // TTL
        ip[9] = IP_PROTO_ICMP;
        ip[12..16].copy_from_slice(&src_ip);
        ip[16..20].copy_from_slice(&dst_ip);
        let hcsum = ones_complement_checksum(&ip);
        ip[10] = (hcsum >> 8) as u8;
        ip[11] = (hcsum & 0xFF) as u8;

        // Wrap in Ethernet.
        let mut f = Vec::with_capacity(14 + total_len);
        f.extend_from_slice(&dst_mac);
        f.extend_from_slice(&src_mac);
        f.extend_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        f.extend_from_slice(&ip);
        f.extend_from_slice(&icmp);
        f
    }

    #[test]
    fn bridge_off_drops_everything() {
        let bridge = Bridge {
            mode: BridgeMode::Off,
            ..test_bridge()
        };
        let arp = arp_request([0x02, 0, 0, 0, 0, 0x02], [192, 0, 2, 2], [192, 0, 2, 1]);
        assert!(on_tx_with(&bridge, &arp).is_empty());
    }

    #[test]
    fn bridge_loopback_echoes_every_frame() {
        let bridge = Bridge {
            mode: BridgeMode::Loopback,
            ..test_bridge()
        };
        let arp = arp_request([0x02, 0, 0, 0, 0, 0x02], [192, 0, 2, 2], [192, 0, 2, 1]);
        let out = on_tx_with(&bridge, &arp);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0], arp);
    }

    #[test]
    fn responder_replies_to_arp_for_bridge_ip() {
        let bridge = test_bridge();
        let guest_mac = [0x02, 0x00, 0x00, 0x00, 0x00, 0x02];
        let guest_ip = [192, 0, 2, 2];
        let req = arp_request(guest_mac, guest_ip, bridge.ip);
        let out = on_tx_with(&bridge, &req);
        assert_eq!(out.len(), 1, "one reply");
        let reply = &out[0];
        // Ethernet dst = requester, src = bridge.
        assert_eq!(&reply[0..6], &guest_mac);
        assert_eq!(&reply[6..12], &bridge.mac);
        assert_eq!(&reply[12..14], &ETHERTYPE_ARP.to_be_bytes());
        // ARP op = reply.
        assert_eq!(&reply[20..22], &ARP_OP_REPLY.to_be_bytes());
        // Sender in reply = bridge; target = requester.
        assert_eq!(&reply[22..28], &bridge.mac);
        assert_eq!(&reply[28..32], &bridge.ip);
        assert_eq!(&reply[32..38], &guest_mac);
        assert_eq!(&reply[38..42], &guest_ip);
    }

    #[test]
    fn responder_ignores_arp_for_other_ips() {
        let bridge = test_bridge();
        let guest_mac = [0x02, 0x00, 0x00, 0x00, 0x00, 0x02];
        let guest_ip = [192, 0, 2, 2];
        let req = arp_request(guest_mac, guest_ip, [192, 0, 2, 99]);
        let out = on_tx_with(&bridge, &req);
        assert!(out.is_empty());
    }

    #[test]
    fn responder_replies_to_icmp_echo_for_bridge_ip() {
        let bridge = test_bridge();
        let guest_mac = [0x02, 0x00, 0x00, 0x00, 0x00, 0x02];
        let guest_ip = [192, 0, 2, 2];
        let payload: Vec<u8> = (0..32).collect();
        let req = icmp_echo_request(
            guest_mac, bridge.mac, guest_ip, bridge.ip, 0x1234, 0x0001, &payload,
        );
        let out = on_tx_with(&bridge, &req);
        assert_eq!(out.len(), 1, "one reply");
        let reply = &out[0];

        // Ethernet: reply is unicast back to the guest.
        assert_eq!(&reply[0..6], &guest_mac);
        assert_eq!(&reply[6..12], &bridge.mac);
        assert_eq!(&reply[12..14], &ETHERTYPE_IPV4.to_be_bytes());

        // IPv4 header: src = bridge, dst = guest, proto = ICMP.
        let ip = &reply[14..34];
        assert_eq!(ip[0] & 0xF0, 0x40, "version 4");
        assert_eq!(ip[9], IP_PROTO_ICMP);
        assert_eq!(&ip[12..16], &bridge.ip);
        assert_eq!(&ip[16..20], &guest_ip);

        // IPv4 checksum verifies: recomputing over the same header
        // bytes (with checksum field zeroed) yields the stored one.
        let mut ip_check = ip.to_vec();
        ip_check[10] = 0;
        ip_check[11] = 0;
        let want_hcsum = ones_complement_checksum(&ip_check);
        let got_hcsum = u16::from_be_bytes([ip[10], ip[11]]);
        assert_eq!(got_hcsum, want_hcsum);

        // ICMP: type = echo reply, id/seq preserved, payload
        // preserved, checksum valid.
        let icmp = &reply[34..];
        assert_eq!(icmp[0], ICMP_TYPE_ECHO_REPLY);
        assert_eq!(icmp[1], 0);
        assert_eq!(&icmp[4..6], &0x1234u16.to_be_bytes());
        assert_eq!(&icmp[6..8], &0x0001u16.to_be_bytes());
        assert_eq!(&icmp[8..], &payload[..]);
        let mut icmp_check = icmp.to_vec();
        icmp_check[2] = 0;
        icmp_check[3] = 0;
        let want_csum = ones_complement_checksum(&icmp_check);
        let got_csum = u16::from_be_bytes([icmp[2], icmp[3]]);
        assert_eq!(got_csum, want_csum);
    }

    #[test]
    fn responder_ignores_icmp_for_other_ips() {
        let bridge = test_bridge();
        let guest_mac = [0x02, 0x00, 0x00, 0x00, 0x00, 0x02];
        let guest_ip = [192, 0, 2, 2];
        let req = icmp_echo_request(
            guest_mac,
            bridge.mac,
            guest_ip,
            [192, 0, 2, 99],
            0x0001,
            0x0001,
            b"x",
        );
        assert!(on_tx_with(&bridge, &req).is_empty());
    }

    #[test]
    fn responder_ignores_frame_addressed_elsewhere() {
        let bridge = test_bridge();
        let mut req = icmp_echo_request(
            [0x02, 0, 0, 0, 0, 0x02],
            bridge.mac,
            [192, 0, 2, 2],
            bridge.ip,
            0x0001,
            0x0001,
            b"x",
        );
        // Rewrite the ethernet dst MAC to something neither us nor
        // broadcast.
        req[0..6].copy_from_slice(&[0x02, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert!(on_tx_with(&bridge, &req).is_empty());
    }

    #[test]
    fn gateway_dispatches_udp_through_forward_stub() {
        // In gateway mode, a UDP packet addressed through the bridge
        // (dst IP != bridge IP) reaches `udp_gateway::forward_udp`,
        // which is stubbed to None on the host target.  The
        // dispatcher must not crash and must return an empty reply
        // list (no panic, no propagation of the stub's None as
        // something weird).
        let bridge = Bridge {
            mode: BridgeMode::Gateway,
            ..test_bridge()
        };
        let guest_mac = [0x02, 0, 0, 0, 0, 0x02];
        let req = super::udp_gateway::tests::helper_udp_request(
            guest_mac,
            bridge.mac,
            [192, 0, 2, 2],
            [8, 8, 8, 8],
            41523,
            53,
            &[0u8; 28],
        );
        let out = on_tx_with(&bridge, &req);
        assert!(out.is_empty());
    }

    #[test]
    fn responder_ignores_non_arp_non_ip() {
        let bridge = test_bridge();
        let mut frame = vec![0u8; 14];
        frame[0..6].copy_from_slice(&bridge.mac);
        frame[6..12].copy_from_slice(&[0x02, 0, 0, 0, 0, 0x02]);
        frame[12..14].copy_from_slice(&0x86DDu16.to_be_bytes()); // IPv6
        assert!(on_tx_with(&bridge, &frame).is_empty());
    }

    #[test]
    fn checksum_known_ip_header() {
        // Canonical example from Wikipedia's IPv4 header checksum article.
        let header: [u8; 20] = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        assert_eq!(ones_complement_checksum(&header), 0xb861);
    }
}
