//! TCP gateway — terminates guest TCP connections inside the
//! component using smoltcp as the in-bridge state machine, then
//! forwards the resulting byte streams to the real internet via
//! `wasi:sockets/tcp`.
//!
//! ## How it fits in
//!
//! The UDP gateway from the previous session is stateless: each
//! datagram opens a fresh wasi socket, sends, receives once,
//! closes.  TCP can't work that way — sequence numbers, window,
//! retransmit, FIN handshake all need real state.  Hand-rolling
//! that is a recipe for subtle bugs (Linux is picky about TCP),
//! so we delegate to **smoltcp**, a battle-tested embedded
//! TCP/IP stack.
//!
//! smoltcp is configured as the bridge endpoint:
//!
//!   * IPv4 address = `bridge.ip` (e.g. 10.0.0.1)
//!   * `set_any_ip(true)` — accepts packets addressed to *any*
//!     IP, treating them as if addressed to the bridge.  Combined
//!     with a default route through the bridge itself, this lets
//!     the smoltcp interface terminate a SYN sent to e.g.
//!     93.184.216.34:80 just as if it had been addressed to
//!     10.0.0.1:80.
//!   * One TcpSocket listening on `(addr=None, port=80)`, the
//!     wildcard form of [`smoltcp::wire::IpListenEndpoint`].  In
//!     this first cut the gateway only handles HTTP — wget /
//!     curl over port 80.  Other ports get dropped.  Future cut
//!     can add a small pool of listeners for 443, etc.
//!
//! ## Per-connection flow
//!
//! 1. Guest sends SYN to (real_ip, 80) via the bridge MAC.
//! 2. on_frame queues the frame in our `BridgeDevice` and calls
//!    `iface.poll()`.  smoltcp's TCP state machine drives the
//!    listener socket from `LISTEN` to `SYN_RECEIVED`, drains a
//!    SYN-ACK out via the device's transmit token, and we collect
//!    that into `out_frames` for push_rx.
//! 3. The guest ACKs.  `on_frame` runs again, smoltcp moves the
//!    socket to `ESTABLISHED`.
//! 4. We notice the state transition during the post-poll housekeeping
//!    and open a `wasi:sockets/tcp` client connection to the
//!    *original* destination IP (which we extracted from the SYN).
//!    The smoltcp socket and the wasi socket are now paired.
//! 5. The guest sends a request body.  smoltcp `recv`s the bytes;
//!    we forward them to the wasi socket via `OutputStream::write`.
//! 6. The wasi socket reports input ready (via its `subscribe`
//!    pollable, polled in `tick()`).  We `read` from the wasi
//!    InputStream and call `socket.send_slice` to push the bytes
//!    back through smoltcp, which builds the TCP segment and emits
//!    it via the device.
//! 7. On orderly close (guest FIN or wasi EOF), we close the
//!    other side and re-arm the listener for the next connection.
//!
//! ## Scope limits (intentional, will revisit)
//!
//! * **Single connection at a time.**  A second SYN arriving
//!   while the gateway is busy is silently dropped.  The listener
//!   re-arms after the active connection closes.
//! * **Port 80 only.**  Configurable via `V86_NE2K_GATEWAY_PORT`
//!   (default 80).  No DNS port, no HTTPS, no SSH.
//! * **Destination IPs are taken from the original SYN's IPv4
//!   header.**  No `set_hostname` or split-horizon DNS.
//! * **No fragmentation.**  smoltcp will drop fragmented frames.
//! * **Synchronous wasi reads** with a short blocking poll.  Bursty
//!   downloads will still feel acceptable because each main-loop
//!   tick gets one `tick()` call to drain pending bytes.

use std::sync::Mutex;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address, Ipv4Cidr};

use super::Bridge;

/// Listener port the gateway accepts inbound TCP connections on.
/// `V86_NE2K_GATEWAY_PORT` overrides via main.rs at startup.
static LISTEN_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(80);

pub fn set_listen_port(port: u16) {
    LISTEN_PORT.store(port, std::sync::atomic::Ordering::Relaxed);
}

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

// ---- Top-level gateway state ----

/// One outbound wasi-sockets TCP connection paired to the active
/// smoltcp listener socket.  We keep the streams as Options so
/// `Drop` order is deterministic when we tear down.
#[cfg(target_arch = "wasm32")]
struct ActiveConnection {
    /// Remote host address — kept for diagnostic log lines.
    #[allow(dead_code)]
    remote_ip: [u8; 4],
    #[allow(dead_code)]
    remote_port: u16,
    /// Set true once we've told smoltcp the remote half is shut.
    /// Used to suppress the FIN signalling on every poll once it's
    /// already been delivered.
    eof_signaled: bool,
    /// Set true once we've told wasi-sockets our write side is done.
    /// Similar anti-repeat guard for the output direction.
    write_shut: bool,
    // Field order below matters: Rust drops fields top-down in
    // declaration order, and wasi-sockets requires child resources
    // (InputStream, OutputStream) to be dropped before the parent
    // TcpSocket.  Violating this order triggers
    //     "resource has children"
    // traps at drop time.  Keep `socket` as the last field so it
    // drops last.
    input: wasip2::io::streams::InputStream,
    output: wasip2::io::streams::OutputStream,
    /// Owned wasi-sockets TcpSocket.  Dropping this releases the
    /// host's TCP resource.  Kept alive for the connection
    /// lifetime even though we only use input/output.
    #[allow(dead_code)]
    socket: wasip2::sockets::tcp::TcpSocket,
}

/// A wasi-tcp connect attempt in progress.  The connect was
/// `start_connect`ed but we haven't yet called `finish_connect` —
/// that's done asynchronously as the pollable becomes ready so
/// the interpreter main_loop isn't blocked while the real internet
/// completes its handshake (which can take many wall-clock
/// seconds for distant hosts, long enough that the guest's PIT
/// jiffies would jump forward by seconds when main_loop resumes
/// and wget's connect-timeout would trip).
#[cfg(target_arch = "wasm32")]
struct PendingConnect {
    remote_ip: [u8; 4],
    remote_port: u16,
    socket: wasip2::sockets::tcp::TcpSocket,
}

#[cfg(not(target_arch = "wasm32"))]
struct ActiveConnection {
    remote_ip: [u8; 4],
    remote_port: u16,
}

#[cfg(not(target_arch = "wasm32"))]
struct PendingConnect {
    remote_ip: [u8; 4],
    remote_port: u16,
}

struct State {
    /// Bridge MAC, captured at construction time for diagnostics.
    /// Held here rather than re-read from BRIDGE every poll so the
    /// smoltcp interface MAC and the bridge MAC can never drift.
    #[allow(dead_code)]
    bridge_mac: [u8; 6],
    bridge_ip: [u8; 4],
    iface: Interface,
    sockets: SocketSet<'static>,
    device: BridgeDevice,
    listener: SocketHandle,
    connecting: Option<PendingConnect>,
    active: Option<ActiveConnection>,
    boot: std::time::Instant,
}

impl State {
    fn new(bridge: &Bridge) -> Self {
        let mut device = BridgeDevice::new();
        let now = Instant::from_millis(0);
        let mac = EthernetAddress(bridge.mac);
        let config = Config::new(HardwareAddress::Ethernet(mac));
        let mut iface = Interface::new(config, &mut device, now);

        // Assign the bridge IP and add a default route through ourselves.
        // any_ip + the self-gatewayed route together let smoltcp accept
        // packets addressed to *any* IP, treating them as if addressed
        // to the bridge.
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

        // Allocate the listener TcpSocket and put it in LISTEN.
        let mut sockets = SocketSet::new(Vec::new());
        let rx_buf = tcp::SocketBuffer::new(vec![0u8; 64 * 1024]);
        let tx_buf = tcp::SocketBuffer::new(vec![0u8; 64 * 1024]);
        let mut listener = tcp::Socket::new(rx_buf, tx_buf);
        let port = LISTEN_PORT.load(std::sync::atomic::Ordering::Relaxed);
        listener.listen(port).expect("listen on port");
        let listener_handle = sockets.add(listener);

        Self {
            bridge_mac: bridge.mac,
            bridge_ip: bridge.ip,
            iface,
            sockets,
            device,
            listener: listener_handle,
            connecting: None,
            active: None,
            boot: std::time::Instant::now(),
        }
    }

    fn now(&self) -> Instant {
        let elapsed = self.boot.elapsed().as_millis() as i64;
        Instant::from_millis(elapsed)
    }

    /// Re-arm the listener for the next connection.  Called after
    /// the active connection closes.
    fn rearm_listener(&mut self) {
        // Drop any in-flight or established wasi socket first to
        // release host resources.
        self.connecting = None;
        self.active = None;
        // Reset the listener socket so it transitions back to LISTEN.
        let port = LISTEN_PORT.load(std::sync::atomic::Ordering::Relaxed);
        let socket = self.sockets.get_mut::<tcp::Socket>(self.listener);
        socket.abort();
        let _ = socket.listen(port);
    }
}

/// Lazy-initialized state.  `init_or_get` constructs on first use
/// because BRIDGE config isn't known at static-construction time.
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<R>(bridge: &Bridge, f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock().unwrap();
    if guard.is_none() {
        *guard = Some(State::new(bridge));
    }
    f(guard.as_mut().unwrap())
}

// ---- Public entry points ----

/// Process a frame the guest just transmitted.  We feed only TCP
/// and ARP frames into smoltcp:
///
///   * **ARP** — required so smoltcp's neighbor cache learns
///     `guest_ip → guest_mac` from the sender fields of the
///     guest's ARP requests.  Without this smoltcp can't address
///     replies and ends up ARP-flooding the network.  smoltcp's
///     own ARP replies are *discarded* — the simple responder in
///     `mod.rs` already answers ARP-for-bridge.ip and we don't
///     want two duplicate replies on the wire.
///
///   * **TCP** — handed to the smoltcp listener socket so its
///     state machine drives connection establishment, sequence
///     numbers, retransmits, and the FIN handshake.  Reply frames
///     come back via [`rewrite_outbound`] which patches the
///     IPv4 source address from smoltcp's bridge IP to the
///     *original destination* the guest was talking to (otherwise
///     the guest's TCP socket would RST on a 4-tuple mismatch).
///
///   * Everything else (UDP, ICMP, IPv6, ...) is handled by the
///     simple responder in `mod.rs` and isn't sent here.
pub fn on_frame(bridge: &Bridge, frame: &[u8]) -> Vec<Vec<u8>> {
    let frame_is_tcp = is_tcp(frame);
    let frame_is_arp = is_arp(frame);
    if !frame_is_tcp && !frame_is_arp {
        return Vec::new();
    }
    with_state(bridge, |state| {
        state.device.inject(frame.to_vec());
        let now = state.now();
        state.iface.poll(now, &mut state.device, &mut state.sockets);
        post_poll(state);
        let raw = state.device.take_outbound();
        if !frame_is_tcp {
            // ARP frame — fed only for neighbor-cache learning.
            // Drop any ARP replies smoltcp produced; the simple
            // responder is authoritative for ARP-for-bridge.ip.
            return Vec::new();
        }
        rewrite_outbound(state, raw)
    })
}

/// Periodic tick — drives smoltcp even when the guest hasn't sent
/// anything.  Called from `net_bridge::tick` once per main_loop
/// iteration.  This is what lets bytes received from the wasi-
/// sockets side get pushed into smoltcp's send buffer and emitted
/// as TCP segments to the guest, *between* guest TX events.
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

/// After every `iface.poll`, walk the listener socket's state and
/// shuffle bytes between smoltcp and wasi-sockets.  Handles the
/// transitions:
///   LISTEN → SYN_RECEIVED → ESTABLISHED → CLOSE_WAIT → CLOSED
/// and re-arms the listener once the active connection finishes.
///
/// Non-blocking: the wasi-tcp connect happens asynchronously across
/// many `post_poll` invocations because blocking the main_loop for
/// the full handshake would cause the guest's wall-clocked CMOS /
/// HPET to jump forward and trip userspace timeouts.
fn post_poll(state: &mut State) {
    // 1. Detect a freshly-accepted smoltcp side connection and
    //    start the wasi-tcp connect.  We only start the connect;
    //    finishing it is deferred to step 2 below so the
    //    main_loop isn't blocked on a wall-clock-long handshake.
    if state.connecting.is_none() && state.active.is_none() {
        let socket = state.sockets.get::<tcp::Socket>(state.listener);
        if socket.remote_endpoint().is_some() {
            let local = socket.local_endpoint();
            let original_dst_ip = local
                .and_then(|ep| match ep.addr {
                    IpAddress::Ipv4(a) => Some(a.octets()),
                })
                .unwrap_or(state.bridge_ip);
            let original_dst_port = local.map(|ep| ep.port).unwrap_or(80);
            eprintln!(
                "tcp-gw: accepted, starting wasi-tcp connect to {}.{}.{}.{}:{}",
                original_dst_ip[0],
                original_dst_ip[1],
                original_dst_ip[2],
                original_dst_ip[3],
                original_dst_port,
            );
            match start_wasi_connect(original_dst_ip, original_dst_port) {
                Some(pc) => state.connecting = Some(pc),
                None => {
                    let socket_mut = state.sockets.get_mut::<tcp::Socket>(state.listener);
                    socket_mut.abort();
                    state.rearm_listener();
                    return;
                }
            }
        }
    }

    // 2. Poll any in-flight wasi-tcp connect without blocking.  If
    //    the pollable says ready, call finish_connect and promote
    //    the PendingConnect to an ActiveConnection.
    if state.connecting.is_some() {
        match poll_wasi_connect(state) {
            ConnectProgress::InProgress => {}
            ConnectProgress::Ready => {
                eprintln!("tcp-gw: wasi-tcp handshake complete");
            }
            ConnectProgress::Failed => {
                eprintln!("tcp-gw: wasi-tcp handshake failed, aborting");
                let socket_mut = state.sockets.get_mut::<tcp::Socket>(state.listener);
                socket_mut.abort();
                state.rearm_listener();
                return;
            }
        }
    }

    // 3. If we have an active connection, shuffle bytes both ways.
    let mut should_rearm = false;
    if state.active.is_some() {
        shuffle_active(state, &mut should_rearm);
        // After shuffling, re-poll to flush any newly enqueued
        // smoltcp send-buffer bytes out as TCP segments.
        let now = state.now();
        state.iface.poll(now, &mut state.device, &mut state.sockets);
    }

    // 4. Detect close — smoltcp socket transitions to CLOSED.
    if (state.active.is_some() || state.connecting.is_some())
        && matches!(
            state.sockets.get::<tcp::Socket>(state.listener).state(),
            tcp::State::Closed | tcp::State::TimeWait
        )
    {
        should_rearm = true;
    }

    if should_rearm {
        eprintln!("tcp-gw: connection closed, re-arming listener");
        state.rearm_listener();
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
    Ready,
    Failed,
}

#[cfg(target_arch = "wasm32")]
fn start_wasi_connect(remote_ip: [u8; 4], remote_port: u16) -> Option<PendingConnect> {
    use wasip2::sockets::instance_network::instance_network;
    use wasip2::sockets::network::{
        IpAddressFamily, IpSocketAddress, Ipv4SocketAddress,
    };
    use wasip2::sockets::tcp_create_socket::create_tcp_socket;

    crate::clock::with_clock_frozen(|| {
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
    })
}

/// Non-blocking check for wasi-tcp connect completion.
///
/// Despite its name, wasmtime's `Pollable::ready()` method blocks
/// inside `tokio::block_on` when the pollable isn't yet ready —
/// that's fine for an async client but devastating for our
/// synchronous interpreter, since every wall-clock millisecond
/// of block shows up as 10 virtual seconds to the guest (via the
/// `TIME_SCALE` multiplier in `crate::clock`) and blows past
/// userspace timeouts.  Instead we use
/// `wasi:io/poll::poll([socket_pollable, subscribe_duration(0)])`
/// which the runtime treats as "poll these, return as soon as any
/// is ready".  The zero-duration timer is always already ready,
/// so `poll` returns immediately; the returned ready list tells
/// us whether the socket was *also* ready.
#[cfg(target_arch = "wasm32")]
fn poll_wasi_connect(state: &mut State) -> ConnectProgress {
    use wasip2::clocks::monotonic_clock::subscribe_duration;
    use wasip2::io::poll::poll;

    crate::clock::with_clock_frozen(|| {
        let pc = match state.connecting.as_ref() {
            Some(pc) => pc,
            None => return ConnectProgress::InProgress,
        };
        let socket_p = pc.socket.subscribe();
        let timer = subscribe_duration(0);
        let ready = poll(&[&socket_p, &timer]);
        let socket_ready = ready.contains(&0u32);
        drop(socket_p);
        drop(timer);
        if !socket_ready {
            return ConnectProgress::InProgress;
        }
        // Move the PendingConnect out so we can consume its socket.
        let pc = state.connecting.take().unwrap();
        match pc.socket.finish_connect() {
            Ok((input, output)) => {
                state.active = Some(ActiveConnection {
                    remote_ip: pc.remote_ip,
                    remote_port: pc.remote_port,
                    socket: pc.socket,
                    input,
                    output,
                    eof_signaled: false,
                    write_shut: false,
                });
                ConnectProgress::Ready
            }
            Err(e) => {
                eprintln!("tcp-gw: finish_connect failed: {e:?}");
                ConnectProgress::Failed
            }
        }
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn start_wasi_connect(remote_ip: [u8; 4], remote_port: u16) -> Option<PendingConnect> {
    let _ = (remote_ip, remote_port);
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn poll_wasi_connect(_state: &mut State) -> ConnectProgress {
    ConnectProgress::InProgress
}

#[cfg(target_arch = "wasm32")]
fn shuffle_active(state: &mut State, should_rearm: &mut bool) {
    let active = state.active.as_mut().unwrap();
    let socket = state.sockets.get_mut::<tcp::Socket>(state.listener);

    // Freeze the virtual clock while we call into wasi-sockets so
    // any wall-clock spikes from tokio scheduling don't amplify
    // into multi-second jumps in guest time.
    crate::clock::with_clock_frozen(|| {
        // 1. Drain bytes from smoltcp recv buffer → wasi output stream.
        while socket.can_recv() {
            let mut buf = [0u8; 4096];
            let n = match socket.recv_slice(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    eprintln!("tcp-gw: smoltcp recv_slice err: {e:?}");
                    break;
                }
            };
            if n == 0 {
                break;
            }
            // wasi OutputStream::write takes a list<u8>; check_write
            // returns the permit count (back-pressure).
            let permit = active.output.check_write().unwrap_or(0);
            if permit == 0 {
                eprintln!("tcp-gw: wasi out stream not ready, dropping {n} bytes");
                break;
            }
            let to_write = (permit as usize).min(n);
            if let Err(e) = active.output.write(&buf[..to_write]) {
                eprintln!("tcp-gw: wasi write err: {e:?}");
                *should_rearm = true;
                return;
            }
        }

        // 2. Pull bytes from wasi input stream → smoltcp send buffer.
        //    Only check once per tick, with a small max, so we don't
        //    starve the rest of the bridge.
        let space = socket.send_capacity().saturating_sub(socket.send_queue());
        if space > 0 && socket.may_send() {
            match active.input.read(space.min(4096) as u64) {
                Ok(bytes) if !bytes.is_empty() => {
                    if let Err(e) = socket.send_slice(&bytes) {
                        eprintln!("tcp-gw: smoltcp send_slice err: {e:?}");
                    }
                }
                Ok(_) => {}
                Err(wasip2::io::streams::StreamError::Closed) => {
                    if !active.eof_signaled {
                        eprintln!("tcp-gw: wasi input EOF — closing smoltcp socket");
                        socket.close();
                        active.eof_signaled = true;
                    }
                }
                Err(e) => {
                    eprintln!("tcp-gw: wasi read err: {e:?}");
                    *should_rearm = true;
                }
            }
        }
    });

    // 3. If smoltcp socket is shutting down the remote half, signal
    //    EOF to the wasi side by closing the output stream.  This
    //    tells the host peer that we've finished sending.
    if matches!(socket.state(), tcp::State::CloseWait) && !active.write_shut {
        eprintln!("tcp-gw: smoltcp side CLOSE_WAIT — half-closing wasi side");
        active.write_shut = true;
        // Dropping the OutputStream (via replacing with a fresh
        // empty one isn't allowed — the correct signal is for wasi
        // to drop the resource.  We leave it as-is; the wasi side
        // receives EOF via socket close when we drop the whole
        // ActiveConnection at rearm time.)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn shuffle_active(_state: &mut State, _should_rearm: &mut bool) {
    // host stub — no wasi side
}

// ---- Egress rewriting ----

/// Walk every frame smoltcp emitted and, for any TCP/IPv4 frame
/// destined to the guest, rewrite the IPv4 source from smoltcp's
/// configured IP (the bridge IP) to the *original destination*
/// the guest was talking to.  Both the IP header checksum and
/// the TCP checksum (which folds in a pseudo-header containing
/// src/dst IPs) need recomputation.
///
/// Without this rewrite, smoltcp's SYN-ACK would have
/// `src=bridge.ip` and the guest's connecting socket would RST
/// because its 4-tuple is `(bridge.ip, _) ↔ (real_ip, port)`,
/// not `(bridge.ip, _) ↔ (bridge.ip, port)`.
///
/// Non-TCP frames pass through unchanged, as do TCP frames seen
/// when no active connection is established (rare — usually only
/// late ACKs from a just-closed connection).
fn rewrite_outbound(state: &State, frames: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let original_dst = match &state.active {
        Some(active) => active.remote_ip,
        None => return frames,
    };
    frames
        .into_iter()
        .map(|mut f| {
            if is_tcp(&f) {
                rewrite_ipv4_src(&mut f, original_dst);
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
    // Patch source IP.
    frame[ip_start + 12..ip_start + 16].copy_from_slice(&new_src);
    // Recompute IPv4 header checksum.
    frame[ip_start + 10] = 0;
    frame[ip_start + 11] = 0;
    let csum = super::ones_complement_checksum(&frame[ip_start..ip_start + ihl]);
    frame[ip_start + 10] = (csum >> 8) as u8;
    frame[ip_start + 11] = (csum & 0xFF) as u8;
    // Recompute TCP checksum.  The TCP checksum covers a
    // pseudo-header (src+dst IP, zero, protocol, tcp_length)
    // plus the TCP segment itself.
    let total_len = u16::from_be_bytes([frame[ip_start + 2], frame[ip_start + 3]]) as usize;
    let tcp_start = ip_start + ihl;
    let tcp_len = total_len.saturating_sub(ihl);
    if frame.len() < tcp_start + tcp_len || tcp_len < 20 {
        return;
    }
    // Zero the existing checksum field (TCP header offset 16, 17).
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
    // Pseudo-header
    sum += words(src);
    sum += words(dst);
    sum += 6; // protocol = TCP
    sum += tcp.len() as u32;
    // TCP segment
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
    ip[9] == 6 // TCP protocol number
}

fn is_arp(frame: &[u8]) -> bool {
    if frame.len() < 14 {
        return false;
    }
    u16::from_be_bytes([frame[12], frame[13]]) == super::ETHERTYPE_ARP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_tcp_recognises_tcp_frames() {
        // Ethernet + minimal IPv4 with proto = 6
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
    fn on_frame_returns_empty_for_non_tcp() {
        let bridge = Bridge {
            mac: [0x02, 0, 0, 0, 0, 0x01],
            ip: [10, 0, 0, 1],
            mode: super::super::BridgeMode::Gateway,
        };
        let frame = vec![0u8; 14 + 28]; // arp-shaped
        let out = on_frame(&bridge, &frame);
        assert!(out.is_empty());
    }
}
