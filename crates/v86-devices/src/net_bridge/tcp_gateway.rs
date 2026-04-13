//! TCP gateway — terminates guest TCP connections inside the
//! component using smoltcp as the in-bridge state machine, then
//! forwards the resulting byte streams to the real internet via
//! `wasi:sockets/tcp`.
//!
//! ## How it fits in
//!
//! The UDP gateway is stateless: each datagram opens a fresh wasi
//! socket, sends, receives once, closes.  TCP can't work that way
//! — sequence numbers, window, retransmit, FIN handshake all need
//! real state.  Hand-rolling that is a recipe for subtle bugs
//! (Linux is picky about TCP), so we delegate to **smoltcp**, a
//! battle-tested embedded TCP/IP stack.
//!
//! smoltcp is configured as the bridge endpoint:
//!
//!   * IPv4 address = `bridge.ip` (e.g. 10.0.0.1)
//!   * `set_any_ip(true)` — accepts packets addressed to *any* IP,
//!     treating them as if addressed to the bridge.  Combined with
//!     a default route through the bridge itself, this lets the
//!     smoltcp interface terminate a SYN sent to e.g.
//!     93.184.216.34:80 just as if it had been addressed to
//!     10.0.0.1:80.
//!   * A **pool of TcpSockets** (default 8), each one able to
//!     listen on a different destination port.  When a SYN arrives
//!     on a port that isn't currently covered by a listener, an
//!     idle slot is pulled out of the pool and `listen`ed on that
//!     port.  Once the connection closes the slot returns to Idle
//!     and can be re-used for a fresh port on the next SYN.
//!
//! ## What this means for concurrency
//!
//! * **Multiple destination ports** work — browser-style "open
//!   connections to 80, 443, and 53 at the same time" is supported
//!   up to the pool size.
//! * **Multiple connections to the same port** are *not* — a slot
//!   is identified by its listening port, so while slot 3 is
//!   handling an ongoing :80 connection, a second :80 connection
//!   has nowhere to land and the SYN is dropped (smoltcp will
//!   eventually RST the guest).  Revisiting this requires per-
//!   connection state keyed by the full 4-tuple, not just the
//!   local port.
//!
//! ## Per-connection flow (unchanged from the previous revision)
//!
//! 1. Guest sends SYN to (real_ip, port) via the bridge MAC.
//! 2. `on_frame` parses the destination port from the SYN and
//!    calls [`State::ensure_listener`] to make sure some slot is
//!    listening on it.  If no idle slot is available the frame
//!    falls through — smoltcp drops it.
//! 3. The frame is fed into smoltcp's Interface via the
//!    `BridgeDevice`.  smoltcp picks the matching listener socket
//!    and drives it LISTEN → SYN_RECEIVED.  A SYN-ACK is queued in
//!    the device's tx buffer.
//! 4. `post_poll` walks every slot and, for each Listening slot
//!    whose smoltcp socket has a remote endpoint, starts a
//!    `wasi:sockets/tcp` connect to the original destination.
//!    The slot moves to Connecting with the PendingConnect.
//! 5. On subsequent ticks, `post_poll` polls each Connecting slot
//!    non-blockingly with `poll([socket_pollable,
//!    subscribe_duration(0)])`.  When the pollable is ready,
//!    `finish_connect` produces InputStream + OutputStream and the
//!    slot moves to Active.
//! 6. For every Active slot, `shuffle_slot` shuttles bytes both
//!    ways each tick: smoltcp recv → wasi output, wasi input →
//!    smoltcp send.
//! 7. Outbound TCP frames emitted by smoltcp are rewritten before
//!    they reach the NE2000: [`rewrite_outbound`] finds the slot
//!    whose listener port matches the TCP segment's source port
//!    and swaps the IPv4 source from smoltcp's bridge IP to the
//!    slot's original destination IP.  Both checksums are
//!    recomputed.
//! 8. On orderly close (smoltcp Closed/TimeWait), the slot drops
//!    its wasi resources and returns to Idle.
//!
//! ## Scope limits (still deliberately tight)
//!
//! * One connection per destination port at any given time (see
//!   above).
//! * No listener for arbitrary ephemeral-port-based services, i.e.
//!   the slot has to be matched by the SYN's destination port.
//! * Synchronous wasi I/O.  Bursty downloads feel acceptable
//!   because each main-loop tick gets one `shuffle_slot` call per
//!   active slot.

use std::sync::Mutex;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address, Ipv4Cidr};

use super::Bridge;

/// Number of TcpSocket slots in the pool.  Also the maximum number
/// of concurrently handled TCP destination ports.  Tuned for a
/// browser-like workload (HTTP + HTTPS + a couple extras).
const SLOT_POOL_SIZE: usize = 8;

/// Size of each smoltcp Tcp socket's rx/tx buffer.  64 KiB is
/// comfortable for HTTP responses; larger downloads get chunked.
const SOCKET_BUFFER_BYTES: usize = 64 * 1024;

/// Internal smoltcp Device that buffers Ethernet frames in / out.
/// Frames pushed via `inject` come from the ne2k TXP path; frames
/// pulled via `take_outbound` go to push_rx.
#[derive(Default)]
struct BridgeDevice {
    rx: std::collections::VecDeque<Vec<u8>>,
    tx: std::collections::VecDeque<Vec<u8>>,
    mtu: usize,
}

impl BridgeDevice {
    fn new() -> Self {
        Self {
            rx: Default::default(),
            tx: Default::default(),
            mtu: 1500,
        }
    }

    fn inject(&mut self, frame: Vec<u8>) {
        self.rx.push_back(frame);
    }

    fn take_outbound(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.tx).into()
    }
}

impl Device for BridgeDevice {
    type RxToken<'a> = BridgeRxToken;
    type TxToken<'a> = BridgeTxToken<'a>;

    fn receive(&mut self, _ts: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let frame = self.rx.pop_front()?;
        Some((
            BridgeRxToken { buf: frame },
            BridgeTxToken { tx: &mut self.tx },
        ))
    }

    fn transmit(&mut self, _ts: Instant) -> Option<Self::TxToken<'_>> {
        Some(BridgeTxToken { tx: &mut self.tx })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.max_transmission_unit = self.mtu;
        caps.medium = Medium::Ethernet;
        caps
    }
}

struct BridgeRxToken {
    buf: Vec<u8>,
}

impl RxToken for BridgeRxToken {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.buf)
    }
}

struct BridgeTxToken<'a> {
    tx: &'a mut std::collections::VecDeque<Vec<u8>>,
}

impl<'a> TxToken for BridgeTxToken<'a> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = vec![0u8; len];
        let r = f(&mut buf);
        self.tx.push_back(buf);
        r
    }
}

// ---- Per-slot connection state ----

/// Lifecycle state of one slot in the pool.
enum SlotState {
    /// Nothing going on — the smoltcp socket is in CLOSED state
    /// and ready to be re-listened on whatever port the next SYN
    /// targets.
    Idle,
    /// Smoltcp socket is in LISTEN on `port`, waiting for a SYN.
    Listening(u16),
    /// Guest SYN accepted; waiting for the outbound wasi-tcp
    /// connect to complete (wasip2 path).
    Connecting(u16, PendingConnect),
    /// Both halves established; bytes flow in both directions
    /// through the wasip2 byte-shuffle.
    Active(u16, ActiveConnection),
    /// Wasip3 one-shot mode: smoltcp accepted the SYN and we're
    /// buffering guest request bytes in-memory.  When we detect
    /// a complete HTTP request (CRLFCRLF terminator) or the guest
    /// half-closes its write side, we invoke
    /// `tcp_gateway_p3::fetch_oneshot` with the buffered bytes,
    /// stream the response back through smoltcp's send buffer,
    /// and close our end.  Only reachable when `target_env="p3"`
    /// AND `V86_TCP_BACKEND=p3`.
    #[cfg(target_env = "p3")]
    OneShot(u16, OneShotState),
}

impl SlotState {
    /// Listening port, if the slot is currently handling a
    /// destination port.  Used by the egress rewriter to map
    /// outgoing TCP segments back to the right original dst IP.
    fn port(&self) -> Option<u16> {
        match self {
            SlotState::Idle => None,
            SlotState::Listening(p) => Some(*p),
            SlotState::Connecting(p, _) => Some(*p),
            SlotState::Active(p, _) => Some(*p),
            #[cfg(target_env = "p3")]
            SlotState::OneShot(p, _) => Some(*p),
        }
    }

    /// Original destination IP from the SYN, needed for egress
    /// rewrite.  Only meaningful past SYN_RECEIVED.
    fn original_dst_ip(&self) -> Option<[u8; 4]> {
        match self {
            SlotState::Connecting(_, pc) => Some(pc.remote_ip),
            SlotState::Active(_, conn) => Some(conn.remote_ip),
            #[cfg(target_env = "p3")]
            SlotState::OneShot(_, oneshot) => Some(oneshot.original_dst_ip),
            _ => None,
        }
    }
}

/// Buffered-request state for the wasip3 one-shot path.
#[cfg(target_env = "p3")]
struct OneShotState {
    /// Original destination IP the guest addressed the SYN to —
    /// extracted from smoltcp's `local_endpoint()` at accept time
    /// (thanks to `set_any_ip(true)`).  Used both as the
    /// `fetch_oneshot` target AND as the egress-rewrite src IP
    /// on smoltcp's outgoing frames.
    original_dst_ip: [u8; 4],
    original_dst_port: u16,
    /// Request bytes accumulated from smoltcp's recv buffer so
    /// far.  Capped at 64 KiB — longer requests get the fetch
    /// fired early with whatever we have.
    request: Vec<u8>,
    /// True once we've actually called `fetch_oneshot` — prevents
    /// firing the request twice for the same connection.
    fetched: bool,
}

#[cfg(target_env = "p3")]
impl OneShotState {
    const REQUEST_CAP: usize = 64 * 1024;

    fn new(dst_ip: [u8; 4], dst_port: u16) -> Self {
        Self {
            original_dst_ip: dst_ip,
            original_dst_port: dst_port,
            request: Vec::with_capacity(4096),
            fetched: false,
        }
    }

    /// True if the buffered request looks complete — either we've
    /// seen the HTTP header terminator or the request buffer is
    /// at the cap.  Cheap substring search; fine for small HTTP
    /// requests which is the only case this path handles.
    fn request_complete(&self) -> bool {
        if self.request.len() >= Self::REQUEST_CAP {
            return true;
        }
        self.request
            .windows(4)
            .any(|w| w == b"\r\n\r\n")
    }
}

struct Slot {
    handle: SocketHandle,
    state: SlotState,
}

/// One outbound wasi-sockets TCP connection paired to a slot's
/// smoltcp listener.
#[cfg(target_arch = "wasm32")]
struct ActiveConnection {
    remote_ip: [u8; 4],
    #[allow(dead_code)]
    remote_port: u16,
    /// Set true once we've called `socket.close()` on the smoltcp
    /// side to mirror a wasi EOF.  Used to suppress repeat close
    /// calls on subsequent ticks.
    eof_signaled: bool,
    /// Set true once we've noticed smoltcp went CloseWait.
    /// Currently only used for logging; we rely on Idle-transition
    /// drop order to release wasi resources.
    write_shut: bool,
    // Drop order: Rust drops fields top-down, and wasi-sockets
    // requires child resources (InputStream, OutputStream) to be
    // dropped before their parent TcpSocket — otherwise the
    // runtime traps at drop time with "resource has children".
    // Keep `socket` as the last field so it drops last.
    input: wasip2::io::streams::InputStream,
    output: wasip2::io::streams::OutputStream,
    #[allow(dead_code)]
    socket: wasip2::sockets::tcp::TcpSocket,
}

/// A wasi-tcp connect attempt in progress.  start_connect has
/// been called but finish_connect hasn't yet; `poll_wasi_connect`
/// drives the completion without blocking the main_loop.
#[cfg(target_arch = "wasm32")]
struct PendingConnect {
    remote_ip: [u8; 4],
    remote_port: u16,
    socket: wasip2::sockets::tcp::TcpSocket,
}

#[cfg(not(target_arch = "wasm32"))]
struct ActiveConnection {
    remote_ip: [u8; 4],
    #[allow(dead_code)]
    remote_port: u16,
}

#[cfg(not(target_arch = "wasm32"))]
struct PendingConnect {
    remote_ip: [u8; 4],
    #[allow(dead_code)]
    remote_port: u16,
}

// ---- Top-level gateway state ----

struct State {
    /// Bridge MAC, captured at construction time for diagnostics.
    #[allow(dead_code)]
    bridge_mac: [u8; 6],
    #[allow(dead_code)]
    bridge_ip: [u8; 4],
    iface: Interface,
    sockets: SocketSet<'static>,
    device: BridgeDevice,
    slots: Vec<Slot>,
    boot: std::time::Instant,
}

impl State {
    fn new(bridge: &Bridge) -> Self {
        let mut device = BridgeDevice::new();
        let now = Instant::from_millis(0);
        let mac = EthernetAddress(bridge.mac);
        let config = Config::new(HardwareAddress::Ethernet(mac));
        let mut iface = Interface::new(config, &mut device, now);

        iface.update_ip_addrs(|ips| {
            let _ = ips.push(IpCidr::Ipv4(Ipv4Cidr::new(
                Ipv4Address::new(
                    bridge.ip[0],
                    bridge.ip[1],
                    bridge.ip[2],
                    bridge.ip[3],
                ),
                24,
            )));
        });
        iface
            .routes_mut()
            .add_default_ipv4_route(Ipv4Address::new(
                bridge.ip[0],
                bridge.ip[1],
                bridge.ip[2],
                bridge.ip[3],
            ))
            .ok();
        iface.set_any_ip(true);

        // Allocate the slot pool.  Every slot starts as Idle (its
        // smoltcp socket created but not yet listening); the first
        // SYN that arrives will pull an Idle slot and call
        // `listen(port)` on it.
        let mut sockets = SocketSet::new(Vec::new());
        let mut slots = Vec::with_capacity(SLOT_POOL_SIZE);
        for _ in 0..SLOT_POOL_SIZE {
            let rx_buf = tcp::SocketBuffer::new(vec![0u8; SOCKET_BUFFER_BYTES]);
            let tx_buf = tcp::SocketBuffer::new(vec![0u8; SOCKET_BUFFER_BYTES]);
            let sock = tcp::Socket::new(rx_buf, tx_buf);
            let handle = sockets.add(sock);
            slots.push(Slot {
                handle,
                state: SlotState::Idle,
            });
        }

        Self {
            bridge_mac: bridge.mac,
            bridge_ip: bridge.ip,
            iface,
            sockets,
            device,
            slots,
            boot: std::time::Instant::now(),
        }
    }

    fn now(&self) -> Instant {
        let elapsed = self.boot.elapsed().as_millis() as i64;
        Instant::from_millis(elapsed)
    }

    /// Make sure some slot is listening on `port`.  If no slot is
    /// already listening on it, pull an idle slot and call
    /// `listen(port)` on it.  Returns true if a listener is now in
    /// place for `port`, false if the pool is full.
    fn ensure_listener(&mut self, port: u16) -> bool {
        // Already covered?
        if self.slots.iter().any(|s| s.state.port() == Some(port)) {
            return true;
        }
        // Find an idle slot.
        let idle_idx = self
            .slots
            .iter()
            .position(|s| matches!(s.state, SlotState::Idle));
        let Some(idx) = idle_idx else {
            eprintln!(
                "tcp-gw: pool full, dropping SYN for port {port} (all {SLOT_POOL_SIZE} slots busy)",
            );
            return false;
        };
        let socket = self.sockets.get_mut::<tcp::Socket>(self.slots[idx].handle);
        // The socket should already be in CLOSED state from a
        // previous `abort`, or fresh from `new`.  Either way
        // `listen()` takes it to LISTEN.
        match socket.listen(port) {
            Ok(()) => {
                self.slots[idx].state = SlotState::Listening(port);
                eprintln!("tcp-gw: slot {idx} listening on port {port}");
                true
            }
            Err(e) => {
                eprintln!("tcp-gw: slot {idx} listen({port}) failed: {e:?}");
                false
            }
        }
    }

    /// Release a slot back to Idle and reset its smoltcp socket so
    /// `ensure_listener` can re-use it on a different port.
    fn release_slot(&mut self, idx: usize) {
        // Drop the per-slot connection state first so wasi
        // resources (input, output, socket) drop in the correct
        // order.  The field order inside ActiveConnection ensures
        // children drop before the parent TcpSocket.
        self.slots[idx].state = SlotState::Idle;
        let socket = self.sockets.get_mut::<tcp::Socket>(self.slots[idx].handle);
        socket.abort();
    }
}

/// Lazy-initialised state.  Constructed on first use because
/// BRIDGE config isn't known at static-construction time.
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<R>(bridge: &Bridge, f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock().unwrap();
    if guard.is_none() {
        *guard = Some(State::new(bridge));
    }
    f(guard.as_mut().unwrap())
}

// ---- Public entry points ----

/// Process a frame the guest just transmitted.  Only TCP and ARP
/// frames are fed into smoltcp — everything else is handled by
/// the simple responder in `mod.rs`.  See the module doc for the
/// dispatcher rationale.
pub fn on_frame(bridge: &Bridge, frame: &[u8]) -> Vec<Vec<u8>> {
    let frame_is_tcp = is_tcp(frame);
    let frame_is_arp = is_arp(frame);
    if !frame_is_tcp && !frame_is_arp {
        return Vec::new();
    }
    with_state(bridge, |state| {
        // If this is a TCP SYN, pre-parse the destination port and
        // ensure some slot is listening on it.  Without this,
        // smoltcp would see the SYN but have no matching listener
        // and silently drop it.
        if frame_is_tcp {
            if let Some(dst_port) = tcp_dst_port(frame) {
                if tcp_has_syn(frame) {
                    state.ensure_listener(dst_port);
                }
            }
        }

        state.device.inject(frame.to_vec());
        let now = state.now();
        state.iface.poll(now, &mut state.device, &mut state.sockets);
        post_poll(state);
        let raw = state.device.take_outbound();
        if !frame_is_tcp {
            // ARP — fed only for neighbor-cache learning.  Drop
            // any ARP replies smoltcp produced; the simple
            // responder in mod.rs is authoritative for
            // ARP-for-bridge.ip.
            return Vec::new();
        }
        rewrite_outbound(state, raw)
    })
}

/// Periodic tick — drives smoltcp even when the guest hasn't sent
/// anything.  Needed so wasi-sockets reads flush bytes back to the
/// guest without waiting for the guest to transmit first.
pub fn tick(bridge: &Bridge) -> Vec<Vec<u8>> {
    with_state(bridge, |state| {
        let now = state.now();
        state.iface.poll(now, &mut state.device, &mut state.sockets);
        post_poll(state);
        let raw = state.device.take_outbound();
        rewrite_outbound(state, raw)
    })
}

// ---- Post-poll housekeeping ----

/// Walk every slot and drive its state forward.  Each slot is
/// handled independently so a slow connect on slot 3 doesn't
/// block progress on slot 5.
fn post_poll(state: &mut State) {
    for idx in 0..state.slots.len() {
        drive_slot(state, idx);
    }

    // A second iface.poll after shuffling lets smoltcp emit any
    // TCP segments that were freshly enqueued by `shuffle_slot`'s
    // `send_slice` calls.
    let now = state.now();
    state.iface.poll(now, &mut state.device, &mut state.sockets);
}

fn drive_slot(state: &mut State, idx: usize) {
    // 1. Listening → {Connecting | OneShot}: if smoltcp accepted
    //    a SYN, decide which outbound path to take.  The wasip3
    //    one-shot path is opt-in via `V86_TCP_BACKEND=p3` and
    //    only compiled in when `target_env = "p3"`.
    let should_start_connect = matches!(state.slots[idx].state, SlotState::Listening(_))
        && state
            .sockets
            .get::<tcp::Socket>(state.slots[idx].handle)
            .remote_endpoint()
            .is_some();
    if should_start_connect {
        let socket = state.sockets.get::<tcp::Socket>(state.slots[idx].handle);
        let local = socket.local_endpoint();
        let original_dst_ip = local
            .and_then(|ep| match ep.addr {
                IpAddress::Ipv4(a) => Some(a.octets()),
            })
            .unwrap_or(state.bridge_ip);
        let original_dst_port = local.map(|ep| ep.port).unwrap_or(0);
        let listen_port = match state.slots[idx].state {
            SlotState::Listening(p) => p,
            _ => original_dst_port,
        };

        #[cfg(target_env = "p3")]
        if std::env::var("V86_TCP_BACKEND").as_deref() == Ok("p3") {
            eprintln!(
                "tcp-gw: slot {idx} accepted, entering wasip3 OneShot buffering for {}.{}.{}.{}:{}",
                original_dst_ip[0],
                original_dst_ip[1],
                original_dst_ip[2],
                original_dst_ip[3],
                original_dst_port,
            );
            state.slots[idx].state = SlotState::OneShot(
                listen_port,
                OneShotState::new(original_dst_ip, original_dst_port),
            );
            return;
        }

        eprintln!(
            "tcp-gw: slot {idx} accepted, starting wasi-tcp connect to {}.{}.{}.{}:{}",
            original_dst_ip[0],
            original_dst_ip[1],
            original_dst_ip[2],
            original_dst_ip[3],
            original_dst_port,
        );
        match start_wasi_connect(original_dst_ip, original_dst_port) {
            Some(pc) => {
                state.slots[idx].state = SlotState::Connecting(listen_port, pc);
            }
            None => {
                state
                    .sockets
                    .get_mut::<tcp::Socket>(state.slots[idx].handle)
                    .abort();
                state.release_slot(idx);
                return;
            }
        }
    }

    // 2. Connecting → Active: poll the wasi-tcp connect non-
    //    blockingly; if ready, finish_connect and promote.
    if matches!(state.slots[idx].state, SlotState::Connecting(_, _)) {
        match poll_wasi_connect(state, idx) {
            ConnectProgress::InProgress => {}
            ConnectProgress::Ready => {
                eprintln!("tcp-gw: slot {idx} wasi-tcp handshake complete");
            }
            ConnectProgress::Failed => {
                eprintln!("tcp-gw: slot {idx} wasi-tcp handshake failed, aborting");
                state
                    .sockets
                    .get_mut::<tcp::Socket>(state.slots[idx].handle)
                    .abort();
                state.release_slot(idx);
                return;
            }
        }
    }

    // 3. Active: shuffle bytes both ways, check for close.
    if matches!(state.slots[idx].state, SlotState::Active(_, _)) {
        let mut should_release = false;
        shuffle_slot(state, idx, &mut should_release);
        // Detect CLOSED / TimeWait and release the slot back to
        // Idle.  Only released after shuffling, so any final bytes
        // coming out of smoltcp still get forwarded.
        if matches!(
            state.sockets.get::<tcp::Socket>(state.slots[idx].handle).state(),
            tcp::State::Closed | tcp::State::TimeWait
        ) {
            should_release = true;
        }
        if should_release {
            eprintln!("tcp-gw: slot {idx} connection closed, releasing");
            state.release_slot(idx);
        }
    }

    // 4. OneShot (wasip3 path): drain smoltcp recv into the
    //    request buffer, fire `fetch_oneshot` when the request is
    //    complete, push response into smoltcp send, and close.
    #[cfg(target_env = "p3")]
    if matches!(state.slots[idx].state, SlotState::OneShot(_, _)) {
        let mut should_release = false;
        drive_oneshot_slot(state, idx, &mut should_release);
        if matches!(
            state.sockets.get::<tcp::Socket>(state.slots[idx].handle).state(),
            tcp::State::Closed | tcp::State::TimeWait
        ) {
            should_release = true;
        }
        if should_release {
            eprintln!("tcp-gw: slot {idx} OneShot closed, releasing");
            state.release_slot(idx);
        }
    }
}

#[cfg(target_arch = "wasm32")]
enum ConnectProgress {
    InProgress,
    Ready,
    Failed,
}

#[cfg(not(target_arch = "wasm32"))]
enum ConnectProgress {
    InProgress,
    #[allow(dead_code)]
    Ready,
    #[allow(dead_code)]
    Failed,
}

#[cfg(target_arch = "wasm32")]
fn start_wasi_connect(remote_ip: [u8; 4], remote_port: u16) -> Option<PendingConnect> {
    use wasip2::sockets::instance_network::instance_network;
    use wasip2::sockets::network::{
        IpAddressFamily, IpSocketAddress, Ipv4SocketAddress,
    };
    use wasip2::sockets::tcp_create_socket::create_tcp_socket;

    let network = instance_network();
    let sock = match create_tcp_socket(IpAddressFamily::Ipv4) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("tcp-gw: create_tcp_socket failed: {e:?}");
            return None;
        }
    };
    let remote = IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port: remote_port,
        address: (remote_ip[0], remote_ip[1], remote_ip[2], remote_ip[3]),
    });
    if let Err(e) = sock.start_connect(&network, remote) {
        eprintln!("tcp-gw: start_connect failed: {e:?}");
        return None;
    }
    Some(PendingConnect {
        remote_ip,
        remote_port,
        socket: sock,
    })
}

/// Non-blocking check for wasi-tcp connect completion on the slot
/// at `idx`.  `Pollable::ready()` is actually blocking inside
/// wasmtime, so we use `poll([sock, timer(0)])` instead — the
/// zero-duration timer guarantees poll returns immediately, and
/// the returned index list tells us whether the socket was ready.
#[cfg(target_arch = "wasm32")]
fn poll_wasi_connect(state: &mut State, idx: usize) -> ConnectProgress {
    use wasip2::clocks::monotonic_clock::subscribe_duration;
    use wasip2::io::poll::poll;

    /// How long `poll` is allowed to block waiting for the wasi-tcp
    /// socket to become ready during a connect handshake.  A small
    /// non-zero duration gives tokio enough time to actually drive
    /// the outbound connect forward — a zero-duration timer returns
    /// immediately and pumps tokio only briefly, which in practice
    /// takes *thousands* of main_loop iterations to finish a single
    /// real-world handshake.
    const POLL_DEADLINE_NS: u64 = 1_000_000; // 1 ms

    // Peek at the PendingConnect without moving it yet.
    let port = match &state.slots[idx].state {
        SlotState::Connecting(p, _) => *p,
        _ => return ConnectProgress::InProgress,
    };
    let pc_ref = match &state.slots[idx].state {
        SlotState::Connecting(_, pc) => pc,
        _ => return ConnectProgress::InProgress,
    };
    let socket_p = pc_ref.socket.subscribe();
    let timer = subscribe_duration(POLL_DEADLINE_NS);
    let ready = poll(&[&socket_p, &timer]);
    let socket_ready = ready.contains(&0u32);
    drop(socket_p);
    drop(timer);
    if !socket_ready {
        return ConnectProgress::InProgress;
    }
    // Move the PendingConnect out so we can consume its socket.
    let pc = match std::mem::replace(&mut state.slots[idx].state, SlotState::Idle) {
        SlotState::Connecting(_, pc) => pc,
        _ => unreachable!(),
    };
    match pc.socket.finish_connect() {
        Ok((input, output)) => {
            state.slots[idx].state = SlotState::Active(
                port,
                ActiveConnection {
                    remote_ip: pc.remote_ip,
                    remote_port: pc.remote_port,
                    socket: pc.socket,
                    input,
                    output,
                    eof_signaled: false,
                    write_shut: false,
                },
            );
            ConnectProgress::Ready
        }
        Err(e) => {
            eprintln!("tcp-gw: finish_connect failed: {e:?}");
            ConnectProgress::Failed
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn start_wasi_connect(remote_ip: [u8; 4], remote_port: u16) -> Option<PendingConnect> {
    let _ = (remote_ip, remote_port);
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn poll_wasi_connect(_state: &mut State, _idx: usize) -> ConnectProgress {
    ConnectProgress::InProgress
}

#[cfg(target_arch = "wasm32")]
fn shuffle_slot(state: &mut State, idx: usize, should_release: &mut bool) {
    let handle = state.slots[idx].handle;
    // Destructure the slot state to get a mutable active ref
    // alongside a mutable smoltcp socket ref.  We pull the state
    // out temporarily to borrow it independently of `state.slots`.
    let mut state_placeholder = SlotState::Idle;
    std::mem::swap(&mut state.slots[idx].state, &mut state_placeholder);
    let (port, mut active) = match state_placeholder {
        SlotState::Active(p, a) => (p, a),
        other => {
            // Not active — put it back and bail.
            state.slots[idx].state = other;
            return;
        }
    };

    let socket = state.sockets.get_mut::<tcp::Socket>(handle);

    // 1. smoltcp recv → wasi output.
    while socket.can_recv() {
        let mut buf = [0u8; 4096];
        let n = match socket.recv_slice(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("tcp-gw: slot {idx} smoltcp recv_slice err: {e:?}");
                break;
            }
        };
        if n == 0 {
            break;
        }
        let permit = active.output.check_write().unwrap_or(0);
        if permit == 0 {
            eprintln!("tcp-gw: slot {idx} wasi out not ready, dropping {n} bytes");
            break;
        }
        let to_write = (permit as usize).min(n);
        if let Err(e) = active.output.write(&buf[..to_write]) {
            eprintln!("tcp-gw: slot {idx} wasi write err: {e:?}");
            *should_release = true;
            break;
        }
    }

    // 2. wasi input → smoltcp send.
    let space = socket.send_capacity().saturating_sub(socket.send_queue());
    if space > 0 && socket.may_send() {
        match active.input.read(space.min(4096) as u64) {
            Ok(bytes) if !bytes.is_empty() => {
                if let Err(e) = socket.send_slice(&bytes) {
                    eprintln!("tcp-gw: slot {idx} smoltcp send_slice err: {e:?}");
                }
            }
            Ok(_) => {}
            Err(wasip2::io::streams::StreamError::Closed) => {
                if !active.eof_signaled {
                    eprintln!("tcp-gw: slot {idx} wasi input EOF — closing smoltcp");
                    socket.close();
                    active.eof_signaled = true;
                }
            }
            Err(e) => {
                eprintln!("tcp-gw: slot {idx} wasi read err: {e:?}");
                *should_release = true;
            }
        }
    }

    // 3. If smoltcp is half-closed, note it for diagnostics.
    if matches!(socket.state(), tcp::State::CloseWait) && !active.write_shut {
        eprintln!("tcp-gw: slot {idx} smoltcp CLOSE_WAIT");
        active.write_shut = true;
    }

    // Put the state back.
    state.slots[idx].state = SlotState::Active(port, active);
}

#[cfg(not(target_arch = "wasm32"))]
fn shuffle_slot(_state: &mut State, _idx: usize, _should_release: &mut bool) {
    // host stub — no wasi side
}

// ---- OneShot (wasip3) drive ----

/// Drive a slot in `OneShot` state one step forward.  Called
/// from `drive_slot` each tick while the slot is buffering a
/// guest request or has just received a wasip3 reply.
///
/// On each call we:
///   1. Drain any new guest bytes from smoltcp's recv buffer
///      into the per-slot request buffer.
///   2. If `request_complete()` says we have a full HTTP
///      request (CRLFCRLF terminator or buffer cap), take the
///      bytes, call `tcp_gateway_p3::fetch_oneshot` — that
///      performs a full wasi 0.3 TCP round-trip inside one
///      `block_on` and returns the peer's response body.
///   3. Feed the response bytes into smoltcp's send buffer in
///      chunks (bounded by send_capacity), and call
///      `socket.close()` to initiate the FIN handshake so the
///      guest sees EOF on its side.
///   4. Release the slot once smoltcp finishes its CLOSED /
///      TimeWait transition (handled by the caller in
///      `drive_slot`).
#[cfg(target_env = "p3")]
fn drive_oneshot_slot(state: &mut State, idx: usize, should_release: &mut bool) {
    let handle = state.slots[idx].handle;

    // Pull the state out so we can borrow it mutably alongside
    // the smoltcp socket.
    let mut state_placeholder = SlotState::Idle;
    std::mem::swap(&mut state.slots[idx].state, &mut state_placeholder);
    let (port, mut oneshot) = match state_placeholder {
        SlotState::OneShot(p, o) => (p, o),
        other => {
            state.slots[idx].state = other;
            return;
        }
    };

    let socket = state.sockets.get_mut::<tcp::Socket>(handle);

    // 1. Drain whatever the guest has sent so far.
    while socket.can_recv() {
        let mut buf = [0u8; 4096];
        let n = match socket.recv_slice(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("tcp-gw: slot {idx} smoltcp recv_slice err: {e:?}");
                break;
            }
        };
        if n == 0 {
            break;
        }
        oneshot.request.extend_from_slice(&buf[..n]);
        if oneshot.request.len() >= OneShotState::REQUEST_CAP {
            break;
        }
    }

    // 2. If the request looks complete and we haven't already
    //    issued the fetch, do it now.  The guest "half-closing"
    //    its side (smoltcp going CloseWait) is also a trigger.
    let guest_closed = matches!(socket.state(), tcp::State::CloseWait);
    let fire = !oneshot.fetched && (oneshot.request_complete() || guest_closed);
    if fire {
        eprintln!(
            "tcp-gw: slot {idx} OneShot firing fetch_oneshot ({} request bytes)",
            oneshot.request.len(),
        );
        oneshot.fetched = true;
        let request = std::mem::take(&mut oneshot.request);
        match super::tcp_gateway_p3::fetch_oneshot(
            oneshot.original_dst_ip,
            oneshot.original_dst_port,
            request,
        ) {
            Some(reply) => {
                eprintln!(
                    "tcp-gw: slot {idx} OneShot received {} reply bytes, enqueueing",
                    reply.len(),
                );
                // Push the reply into smoltcp's send buffer in
                // send_capacity-sized chunks.  If the reply is
                // larger than the send buffer (64 KiB), we drop
                // the overflow — the browser got a truncated
                // page, which is better than a hang.
                let mut offset = 0;
                while offset < reply.len() && socket.may_send() {
                    let space = socket.send_capacity().saturating_sub(socket.send_queue());
                    if space == 0 {
                        eprintln!(
                            "tcp-gw: slot {idx} smoltcp send buffer full, dropping {} remaining reply bytes",
                            reply.len() - offset,
                        );
                        break;
                    }
                    let end = (offset + space).min(reply.len());
                    match socket.send_slice(&reply[offset..end]) {
                        Ok(n) => offset += n,
                        Err(e) => {
                            eprintln!(
                                "tcp-gw: slot {idx} smoltcp send_slice err: {e:?}"
                            );
                            break;
                        }
                    }
                }
                // Close our end so the guest receives FIN and
                // the download terminates cleanly.
                socket.close();
            }
            None => {
                eprintln!("tcp-gw: slot {idx} OneShot fetch returned None, aborting");
                socket.abort();
                *should_release = true;
            }
        }
    }

    // 3. Put the state back so the next tick sees updated state.
    state.slots[idx].state = SlotState::OneShot(port, oneshot);
}

/// Walk every frame smoltcp emitted and rewrite the IPv4 source
/// address from smoltcp's bridge IP to the slot's original
/// destination IP, so the guest's TCP socket 4-tuple matches.
/// The slot is looked up by the outgoing TCP source port, which
/// equals the slot's listener port.
fn rewrite_outbound(state: &State, frames: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    frames
        .into_iter()
        .map(|mut f| {
            if is_tcp(&f) {
                if let Some(src_port) = tcp_src_port(&f) {
                    if let Some(slot) = state
                        .slots
                        .iter()
                        .find(|s| s.state.port() == Some(src_port))
                    {
                        if let Some(orig_dst) = slot.state.original_dst_ip() {
                            rewrite_ipv4_src(&mut f, orig_dst);
                        }
                    }
                }
            }
            f
        })
        .collect()
}

/// Rewrite the IPv4 source-address field of a TCP/IPv4-in-Ethernet
/// frame, then recompute the IPv4 header checksum and the TCP
/// checksum (which uses an IP pseudo-header containing the
/// src/dst addresses).
fn rewrite_ipv4_src(frame: &mut [u8], new_src: [u8; 4]) {
    if frame.len() < 14 + 20 {
        return;
    }
    let ip_start = 14;
    let ihl = (frame[ip_start] & 0x0F) as usize * 4;
    if ihl < 20 || frame.len() < ip_start + ihl {
        return;
    }
    frame[ip_start + 12..ip_start + 16].copy_from_slice(&new_src);
    // IPv4 header checksum.
    frame[ip_start + 10] = 0;
    frame[ip_start + 11] = 0;
    let csum = super::ones_complement_checksum(&frame[ip_start..ip_start + ihl]);
    frame[ip_start + 10] = (csum >> 8) as u8;
    frame[ip_start + 11] = (csum & 0xFF) as u8;
    // TCP checksum (pseudo-header + segment).
    let total_len = u16::from_be_bytes([frame[ip_start + 2], frame[ip_start + 3]]) as usize;
    let tcp_start = ip_start + ihl;
    let tcp_len = total_len.saturating_sub(ihl);
    if frame.len() < tcp_start + tcp_len || tcp_len < 20 {
        return;
    }
    frame[tcp_start + 16] = 0;
    frame[tcp_start + 17] = 0;
    let dst = [
        frame[ip_start + 16],
        frame[ip_start + 17],
        frame[ip_start + 18],
        frame[ip_start + 19],
    ];
    let csum = tcp_checksum(&new_src, &dst, &frame[tcp_start..tcp_start + tcp_len]);
    frame[tcp_start + 16] = (csum >> 8) as u8;
    frame[tcp_start + 17] = (csum & 0xFF) as u8;
}

/// RFC 793 TCP checksum, including the IPv4 pseudo-header.
fn tcp_checksum(src: &[u8; 4], dst: &[u8; 4], tcp: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let words = |bytes: &[u8]| -> u32 {
        let mut s: u32 = 0;
        let mut i = 0;
        while i + 1 < bytes.len() {
            s += ((bytes[i] as u32) << 8) | (bytes[i + 1] as u32);
            i += 2;
        }
        if i < bytes.len() {
            s += (bytes[i] as u32) << 8;
        }
        s
    };
    sum += words(src);
    sum += words(dst);
    sum += 6; // protocol = TCP
    sum += tcp.len() as u32;
    sum += words(tcp);
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

// ---- Helpers ----

fn is_tcp(frame: &[u8]) -> bool {
    if frame.len() < 14 + 20 {
        return false;
    }
    let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    if ethertype != super::ETHERTYPE_IPV4 {
        return false;
    }
    let ip = &frame[14..];
    if ip[0] >> 4 != 4 {
        return false;
    }
    ip[9] == 6
}

fn is_arp(frame: &[u8]) -> bool {
    if frame.len() < 14 {
        return false;
    }
    u16::from_be_bytes([frame[12], frame[13]]) == super::ETHERTYPE_ARP
}

fn tcp_header_start(frame: &[u8]) -> Option<usize> {
    if !is_tcp(frame) {
        return None;
    }
    let ihl = (frame[14] & 0x0F) as usize * 4;
    if ihl < 20 || frame.len() < 14 + ihl + 20 {
        return None;
    }
    Some(14 + ihl)
}

fn tcp_dst_port(frame: &[u8]) -> Option<u16> {
    let tcp = tcp_header_start(frame)?;
    Some(u16::from_be_bytes([frame[tcp + 2], frame[tcp + 3]]))
}

fn tcp_src_port(frame: &[u8]) -> Option<u16> {
    let tcp = tcp_header_start(frame)?;
    Some(u16::from_be_bytes([frame[tcp], frame[tcp + 1]]))
}

fn tcp_has_syn(frame: &[u8]) -> bool {
    match tcp_header_start(frame) {
        Some(tcp) => frame[tcp + 13] & 0x02 != 0,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_tcp_recognises_tcp_frames() {
        let mut frame = vec![0u8; 14 + 20];
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14] = 0x45;
        frame[14 + 9] = 6;
        assert!(is_tcp(&frame));
    }

    #[test]
    fn is_tcp_rejects_udp() {
        let mut frame = vec![0u8; 14 + 20];
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14] = 0x45;
        frame[14 + 9] = 17;
        assert!(!is_tcp(&frame));
    }

    #[test]
    fn is_tcp_rejects_arp() {
        let mut frame = vec![0u8; 14 + 28];
        frame[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
        assert!(!is_tcp(&frame));
    }

    #[test]
    fn tcp_port_helpers_work_on_syn() {
        // 14 + 20 IP + 20 TCP = 54 bytes
        let mut frame = vec![0u8; 14 + 20 + 20];
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14] = 0x45;
        frame[14 + 9] = 6;
        let tcp = 14 + 20;
        frame[tcp] = 0xca;
        frame[tcp + 1] = 0xfe; // src port 0xcafe
        frame[tcp + 2] = 0x00;
        frame[tcp + 3] = 0x50; // dst port 80
        frame[tcp + 13] = 0x02; // SYN flag
        assert_eq!(tcp_src_port(&frame), Some(0xcafe));
        assert_eq!(tcp_dst_port(&frame), Some(80));
        assert!(tcp_has_syn(&frame));
    }

    #[test]
    fn on_frame_returns_empty_for_non_tcp_non_arp() {
        let bridge = Bridge {
            mac: [0x02, 0, 0, 0, 0, 0x01],
            ip: [10, 0, 0, 1],
            mode: super::super::BridgeMode::Gateway,
        };
        // Non-TCP, non-ARP: all zeros with wrong ethertype.
        let mut frame = vec![0u8; 14 + 28];
        frame[12..14].copy_from_slice(&0x86DDu16.to_be_bytes()); // IPv6
        let out = on_frame(&bridge, &frame);
        assert!(out.is_empty());
    }
}
