//! Direct-Host-trait tests for the net-* leaves of
//! `wasip2:host/primitives`.
//!
//! Same shape as `wasip2_host_fs.rs`: bypass the WIT boundary,
//! exercise the Host impls on `HostState` directly. Fast, offline,
//! localhost-only.
//!
//! What's covered:
//! - TCP: create → bind → listen → accept round-trip against a
//!   parallel connect, followed by a send / recv exchange and
//!   clean shutdown / close.
//! - TCP local-addr / remote-addr introspection.
//! - TCP sockopt: send-buffer-size set + read-back.
//! - UDP connected: bind on both ends, connect one to the other,
//!   send-connected → recv-connected round-trip.
//! - UDP unconnected: send-to on one socket, recv-from on another,
//!   verify bytes + peer endpoint round-trip.
//! - `net-poll` reports the naive readable|writable bitmask on any
//!   known socket and rejects unknown ids with invalid-argument.
//! - Sockets share the fd id-space with files — `net-tcp-close` on
//!   a UDP fd errors with invalid-argument (rather than silently
//!   closing).

use std::thread::sleep;
use std::time::{Duration, Instant};

use wasmos_runtime::internal::HostState;
#[cfg(unix)]
use wasmos_runtime::wasip2_host::net_wait_await;
use wasmos_runtime::wasip2_host::wasip2::host::primitives::{Host, HostError, NetEndpoint};

const LOCAL_V4: &[u8] = &[127, 0, 0, 1];

fn spin_wait<F: FnMut() -> Result<bool, HostError>>(mut f: F, label: &str) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        match f() {
            Ok(true) => return,
            Ok(false) => sleep(Duration::from_millis(5)),
            Err(HostError::WouldBlock) => sleep(Duration::from_millis(5)),
            Err(e) => panic!("{label}: {e:?}"),
        }
    }
    panic!("{label} timed out after 5s");
}

#[test]
fn tcp_server_client_round_trip_over_loopback() {
    let mut host = HostState::new();

    // -- server: create, bind to 127.0.0.1:0 (ephemeral), listen --
    let server = host.net_tcp_create(0).expect("create server sock");
    host.net_tcp_bind(server, 0, 0, LOCAL_V4.to_vec())
        .expect("bind server");
    let addr = host
        .net_tcp_local_addr(server)
        .expect("local-addr on bound server");
    let port = addr.port;
    assert_eq!(addr.family, 0);
    assert_eq!(&addr.addr, LOCAL_V4);
    assert!(port > 0, "OS must have assigned an ephemeral port");
    host.net_tcp_listen(server, 4).expect("listen server");

    // -- client: create, connect to the server port. Non-blocking
    //    connect either succeeds immediately or reports would-block.
    let client = host.net_tcp_create(0).expect("create client sock");
    match host.net_tcp_connect(client, 0, port, LOCAL_V4.to_vec()) {
        Ok(()) => {}
        Err(HostError::WouldBlock) => {
            spin_wait(
                || match host.net_tcp_connect_finish(client) {
                    Ok(()) => Ok(true),
                    Err(HostError::WouldBlock) => Ok(false),
                    Err(e) => Err(e),
                },
                "connect-finish",
            );
        }
        Err(e) => panic!("connect: {e:?}"),
    }

    // -- server-side: accept. Poll-and-retry until the pending
    //    connect materializes.
    let mut accepted = None;
    spin_wait(
        || match host.net_tcp_accept(server) {
            Ok(Some(fd)) => {
                accepted = Some(fd);
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => Err(e),
        },
        "accept",
    );
    let accepted = accepted.expect("accept produced an fd");

    // Peer / local addr on the accepted socket should be a matched
    // pair to the client's (with swapped local/remote).
    let acc_peer = host
        .net_tcp_remote_addr(accepted)
        .expect("remote-addr on accepted");
    let client_local = host
        .net_tcp_local_addr(client)
        .expect("local-addr on client");
    assert_eq!(acc_peer.port, client_local.port);
    assert_eq!(&acc_peer.addr, &client_local.addr);

    // -- client → server data. Retry on would-block for both send
    //    and recv, since we're non-blocking on both ends.
    let payload = b"hello sockets";
    spin_wait(
        || match host.net_tcp_send(client, payload.to_vec()) {
            Ok(n) => {
                assert_eq!(n as usize, payload.len(), "short send");
                Ok(true)
            }
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "send",
    );

    let mut received = Vec::new();
    spin_wait(
        || match host.net_tcp_recv(accepted, 64) {
            Ok(buf) if buf.is_empty() => Ok(false), // EOF-ish; wait
            Ok(buf) => {
                received.extend_from_slice(&buf);
                Ok(received.len() >= payload.len())
            }
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "recv",
    );
    assert_eq!(&received, payload);

    // -- shutdown + close both ends --
    host.net_tcp_shutdown(client, 2).expect("shutdown client");
    host.net_tcp_close(client).expect("close client");
    host.net_tcp_close(accepted).expect("close accepted");
    host.net_tcp_close(server).expect("close server");
}

#[test]
fn tcp_sockopt_send_buffer_round_trip() {
    let mut host = HostState::new();
    let sock = host.net_tcp_create(0).expect("create");

    // send-buffer opt id = 6. Ask for a size the kernel is virtually
    // guaranteed to accept. Read it back — kernels commonly return
    // 2× the requested value on Linux (undocumented doubling for
    // metadata overhead), so accept >= requested.
    host.net_tcp_setsockopt(sock, 6, 65_536)
        .expect("setsockopt send-buf");
    let got = host
        .net_tcp_getsockopt(sock, 6)
        .expect("getsockopt send-buf");
    assert!(
        got >= 65_536,
        "kernel-returned send-buf ({got}) below the requested 65536"
    );

    // listen-backlog-size (opt 7) — we track it manually since the
    // kernel doesn't expose readback.
    host.net_tcp_bind(sock, 0, 0, LOCAL_V4.to_vec())
        .expect("bind");
    host.net_tcp_listen(sock, 42).expect("listen");
    let bl = host
        .net_tcp_getsockopt(sock, 7)
        .expect("getsockopt backlog");
    assert_eq!(bl, 42);

    host.net_tcp_close(sock).expect("close");
}

#[test]
fn udp_connected_send_recv_round_trip() {
    let mut host = HostState::new();

    let a = host.net_udp_create(0).expect("create a");
    let b = host.net_udp_create(0).expect("create b");

    host.net_udp_bind(a, 0, 0, LOCAL_V4.to_vec())
        .expect("bind a");
    host.net_udp_bind(b, 0, 0, LOCAL_V4.to_vec())
        .expect("bind b");

    let a_addr = host.net_udp_local_addr(a).expect("local a");
    let b_addr = host.net_udp_local_addr(b).expect("local b");

    // Connect each end to the other's local addr.
    host.net_udp_connect(a, 0, b_addr.port, LOCAL_V4.to_vec())
        .expect("connect a→b");
    host.net_udp_connect(b, 0, a_addr.port, LOCAL_V4.to_vec())
        .expect("connect b→a");

    // send-connected on a, recv-connected on b.
    let payload = b"hi udp";
    spin_wait(
        || match host.net_udp_send_connected(a, payload.to_vec()) {
            Ok(_) => Ok(true),
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "udp send-connected",
    );

    let mut got = Vec::new();
    spin_wait(
        || match host.net_udp_recv_connected(b, 64) {
            Ok(buf) => {
                got = buf;
                Ok(!got.is_empty())
            }
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "udp recv-connected",
    );
    assert_eq!(&got, payload);

    host.net_udp_close(a).expect("close a");
    host.net_udp_close(b).expect("close b");
}

#[test]
fn udp_unconnected_send_to_recv_from_round_trip() {
    let mut host = HostState::new();

    let a = host.net_udp_create(0).expect("create a");
    let b = host.net_udp_create(0).expect("create b");

    host.net_udp_bind(a, 0, 0, LOCAL_V4.to_vec())
        .expect("bind a");
    host.net_udp_bind(b, 0, 0, LOCAL_V4.to_vec())
        .expect("bind b");

    let a_addr = host.net_udp_local_addr(a).expect("local a");
    let b_addr = host.net_udp_local_addr(b).expect("local b");

    let payload = b"unc";
    spin_wait(
        || match host.net_udp_send_to(
            a,
            payload.to_vec(),
            NetEndpoint {
                family: 0,
                port: b_addr.port,
                addr: LOCAL_V4.to_vec(),
                scope_id: 0,
                flow_info: 0,
            },
        ) {
            Ok(_) => Ok(true),
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "udp send-to",
    );

    let mut got = (Vec::new(), None);
    spin_wait(
        || match host.net_udp_recv_from(b, 64) {
            Ok((buf, peer)) => {
                got = (buf, Some(peer));
                Ok(!got.0.is_empty())
            }
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "udp recv-from",
    );
    assert_eq!(&got.0, payload);
    let peer = got.1.expect("peer set");
    assert_eq!(peer.port, a_addr.port);
    assert_eq!(&peer.addr, LOCAL_V4);

    host.net_udp_close(a).expect("close a");
    host.net_udp_close(b).expect("close b");
}

#[test]
fn net_poll_rejects_unknown_fd() {
    let mut host = HostState::new();
    let err = host.net_poll(9_999_999).expect_err("poll unknown");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument for unknown sock, got {err:?}"
    );
}

#[cfg(unix)]
#[test]
fn net_poll_reflects_readable_when_data_pending() {
    let mut host = HostState::new();

    // -- server + client set-up (same pattern as the round-trip
    //    test, but we care about net-poll transitions rather than
    //    the send/recv payload). --
    let server = host.net_tcp_create(0).expect("create server");
    host.net_tcp_bind(server, 0, 0, LOCAL_V4.to_vec())
        .expect("bind server");
    host.net_tcp_listen(server, 4).expect("listen server");
    let port = host.net_tcp_local_addr(server).expect("local").port;

    let client = host.net_tcp_create(0).expect("create client");
    if matches!(
        host.net_tcp_connect(client, 0, port, LOCAL_V4.to_vec()),
        Err(HostError::WouldBlock)
    ) {
        spin_wait(
            || match host.net_tcp_connect_finish(client) {
                Ok(()) => Ok(true),
                Err(HostError::WouldBlock) => Ok(false),
                Err(e) => Err(e),
            },
            "connect-finish",
        );
    }

    // Listener becomes readable once the connect materializes. Poll
    // in a loop so we don't race the OS.
    spin_wait(
        || {
            let mask = host.net_poll(server).expect("poll server");
            // bit 0 = readable
            Ok(mask & 0b001 != 0)
        },
        "listener readable",
    );

    let accepted = spin_accept(&mut host, server);

    // Freshly-accepted socket should be writable but NOT yet
    // readable (nothing sent). Real poll must distinguish this
    // from "readable" — the naive constant would falsely report
    // both bits set.
    let mask = host.net_poll(accepted).expect("poll accepted pre-send");
    assert!(
        mask & 0b010 != 0,
        "accepted socket should be writable pre-send; got mask {mask:#b}"
    );
    assert_eq!(
        mask & 0b001,
        0,
        "accepted socket must NOT be readable before any data is sent; got mask {mask:#b}"
    );

    // Send from the client, then poll the server-side socket until
    // it flips readable. This is the property the busy-loop-vs-real
    // distinction hinges on.
    spin_wait(
        || match host.net_tcp_send(client, b"ping".to_vec()) {
            Ok(_) => Ok(true),
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "send",
    );
    spin_wait(
        || {
            let mask = host.net_poll(accepted).expect("poll accepted");
            Ok(mask & 0b001 != 0)
        },
        "accepted readable post-send",
    );

    // Drain, then confirm readable clears.
    spin_wait(
        || match host.net_tcp_recv(accepted, 64) {
            Ok(b) if !b.is_empty() => Ok(true),
            Ok(_) => Ok(false),
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "recv drain",
    );
    // After drain, another poll should report NOT readable (nothing
    // pending). If the impl still reports readable here, we have the
    // naive-constant bug.
    let mask_after = host.net_poll(accepted).expect("poll accepted post-drain");
    assert_eq!(
        mask_after & 0b001,
        0,
        "accepted socket must NOT be readable after draining all pending data; got mask {mask_after:#b}"
    );

    host.net_tcp_close(client).expect("close client");
    host.net_tcp_close(accepted).expect("close accepted");
    host.net_tcp_close(server).expect("close server");
}

fn spin_accept(host: &mut HostState, server: u32) -> u32 {
    let mut got = None;
    spin_wait(
        || match host.net_tcp_accept(server) {
            Ok(Some(fd)) => {
                got = Some(fd);
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => Err(e),
        },
        "spin_accept",
    );
    got.expect("spin_accept produced an fd")
}

#[test]
fn tcp_send_on_fresh_socket_is_rejected() {
    let mut host = HostState::new();
    let sock = host.net_tcp_create(0).expect("create");
    let err = host
        .net_tcp_send(sock, b"nope".to_vec())
        .expect_err("send on Fresh must be rejected");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument, got {err:?}"
    );
    host.net_tcp_close(sock).expect("close");
}

#[test]
fn tcp_recv_on_bound_but_not_connected_is_rejected() {
    let mut host = HostState::new();
    let sock = host.net_tcp_create(0).expect("create");
    host.net_tcp_bind(sock, 0, 0, LOCAL_V4.to_vec())
        .expect("bind");
    // Bound but neither listening nor connected — recv is meaningless.
    let err = host
        .net_tcp_recv(sock, 16)
        .expect_err("recv on Bound must be rejected");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument, got {err:?}"
    );
    host.net_tcp_close(sock).expect("close");
}

#[test]
fn tcp_local_addr_before_bind_is_rejected() {
    let mut host = HostState::new();
    let sock = host.net_tcp_create(0).expect("create");
    // Fresh socket has no local address until bind.
    let err = host
        .net_tcp_local_addr(sock)
        .expect_err("local-addr on Fresh must be rejected");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument, got {err:?}"
    );
    host.net_tcp_close(sock).expect("close");
}

#[test]
fn tcp_remote_addr_before_connect_is_rejected() {
    let mut host = HostState::new();
    let sock = host.net_tcp_create(0).expect("create");
    host.net_tcp_bind(sock, 0, 0, LOCAL_V4.to_vec())
        .expect("bind");
    // Bound but not connected — remote-addr is meaningless.
    let err = host
        .net_tcp_remote_addr(sock)
        .expect_err("remote-addr on Bound must be rejected");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument, got {err:?}"
    );
    host.net_tcp_close(sock).expect("close");
}

#[test]
fn tcp_shutdown_on_bound_but_not_connected_is_rejected() {
    let mut host = HostState::new();
    let sock = host.net_tcp_create(0).expect("create");
    host.net_tcp_bind(sock, 0, 0, LOCAL_V4.to_vec())
        .expect("bind");
    let err = host
        .net_tcp_shutdown(sock, 2)
        .expect_err("shutdown on Bound must be rejected");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument, got {err:?}"
    );
    host.net_tcp_close(sock).expect("close");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn net_wait_wakes_when_readable_event_fires() {
    // Real event-driven proof: a listener isn't readable until a
    // client connects. Kick off net_wait_await(listener, READABLE)
    // in one tokio task; in another, connect after a short delay.
    // Assert the wait future resolves within a bounded window with
    // the readable bit set.
    //
    // The naive-constant net-poll returns readable|writable
    // immediately; net_wait_await must actually block until the
    // kernel-level readiness event fires. If tokio's AsyncFd
    // registration is wrong, this test hangs (backup timeout is
    // 5 s) or resolves too fast without the readable bit.
    use std::os::fd::AsRawFd;

    let mut host = HostState::new();
    let server = host.net_tcp_create(0).expect("create server");
    host.net_tcp_bind(server, 0, 0, LOCAL_V4.to_vec())
        .expect("bind");
    host.net_tcp_listen(server, 4).expect("listen");
    let port = host.net_tcp_local_addr(server).expect("local").port;

    // Extract server raw fd once and hand it to the wait task.
    let server_raw = match host.wasip2_fs.fds.get(&server).expect("fd present") {
        wasmos_runtime::wasip2_host::FdEntry::TcpSocket(e) => e.socket.as_raw_fd(),
        _ => panic!("expected TcpSocket entry"),
    };

    // Baseline: net_wait_await must NOT be ready immediately (nothing
    // to accept yet). Use a short timeout to enforce that; if the
    // impl returns instantly on an idle listener the test fails.
    let baseline = tokio::time::timeout(
        Duration::from_millis(200),
        net_wait_await(server_raw, tokio::io::Interest::READABLE),
    )
    .await;
    assert!(
        baseline.is_err(),
        "net_wait_await must block on an idle listener; got {baseline:?}"
    );

    // Now spawn the real wait, then trigger a connect. The wait must
    // resolve with the readable bit within the total-elapsed budget.
    let wait_handle =
        tokio::spawn(
            async move { net_wait_await(server_raw, tokio::io::Interest::READABLE).await },
        );

    // Give the wait time to register before firing the event.
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Client connect from a different task (using std::net for
    // simplicity — we don't care about the client-side fd here).
    tokio::task::spawn_blocking(move || {
        let _ = std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port as u16));
    });

    // Wait must resolve promptly with readable set.
    let start = Instant::now();
    let mask = tokio::time::timeout(Duration::from_secs(3), wait_handle)
        .await
        .expect("wait future must resolve within 3 s")
        .expect("wait task must not panic")
        .expect("wait must not error");
    let elapsed = start.elapsed();
    assert!(
        mask & 0b001 != 0,
        "wait must report readable bit; got mask {mask:#b}"
    );
    // Real epoll wake fires within milliseconds; a busy-loop or
    // timer-based fake would take longer. Generous but real bound.
    assert!(
        elapsed < Duration::from_millis(500),
        "wait resolved too slowly ({elapsed:?}); real epoll should be <50ms"
    );

    host.net_tcp_close(server).expect("close");
}

#[cfg(unix)]
#[test]
fn udp_disconnect_kernel_level_clears_peer_association() {
    // Bind a, b, c. Connect a → b. Send a small datagram from c to
    // a — with a still connected to b the kernel drops it (POSIX:
    // connected UDP filters datagrams not from the peer). After
    // disconnect, another datagram from c must be visible via
    // recv-from on a.
    //
    // This is the specific behavior a soft flag-flip would fail:
    // send from c would land in the socket buffer only if the
    // kernel-level connect has actually been undone.
    let mut host = HostState::new();

    let a = host.net_udp_create(0).expect("create a");
    let b = host.net_udp_create(0).expect("create b");
    let c = host.net_udp_create(0).expect("create c");
    host.net_udp_bind(a, 0, 0, LOCAL_V4.to_vec())
        .expect("bind a");
    host.net_udp_bind(b, 0, 0, LOCAL_V4.to_vec())
        .expect("bind b");
    host.net_udp_bind(c, 0, 0, LOCAL_V4.to_vec())
        .expect("bind c");
    let a_addr = host.net_udp_local_addr(a).expect("local a");
    let b_addr = host.net_udp_local_addr(b).expect("local b");

    host.net_udp_connect(a, 0, b_addr.port, LOCAL_V4.to_vec())
        .expect("connect a→b");

    // c sends to a — should be silently dropped while a is
    // connected to b. Give the kernel a beat to drop it.
    host.net_udp_send_to(
        c,
        b"blocked".to_vec(),
        NetEndpoint {
            family: 0,
            port: a_addr.port,
            addr: LOCAL_V4.to_vec(),
            scope_id: 0,
            flow_info: 0,
        },
    )
    .expect("send from c pre-disconnect");
    sleep(Duration::from_millis(50));
    match host.net_udp_recv_from(a, 64) {
        Ok((_, _)) => panic!("connected socket must drop off-peer datagrams"),
        Err(HostError::WouldBlock) => {}
        Err(e) => panic!("unexpected recv-from err: {e:?}"),
    }

    // Now disconnect a — kernel-level, not just flag.
    host.net_udp_disconnect(a).expect("disconnect a");

    // c sends again — must now be visible via recv-from.
    let payload = b"visible".to_vec();
    spin_wait(
        || match host.net_udp_send_to(
            c,
            payload.clone(),
            NetEndpoint {
                family: 0,
                port: a_addr.port,
                addr: LOCAL_V4.to_vec(),
                scope_id: 0,
                flow_info: 0,
            },
        ) {
            Ok(_) => Ok(true),
            Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "send from c post-disconnect",
    );

    let mut got = None;
    spin_wait(
        || match host.net_udp_recv_from(a, 64) {
            Ok((bytes, _)) if !bytes.is_empty() => {
                got = Some(bytes);
                Ok(true)
            }
            Ok(_) | Err(HostError::WouldBlock) => Ok(false),
            Err(e) => Err(e),
        },
        "recv-from on a post-disconnect",
    );
    assert_eq!(got.as_deref(), Some(payload.as_slice()));

    host.net_udp_close(a).expect("close a");
    host.net_udp_close(b).expect("close b");
    host.net_udp_close(c).expect("close c");
}

#[test]
fn cross_type_close_is_rejected() {
    let mut host = HostState::new();

    let tcp = host.net_tcp_create(0).expect("create tcp");
    // net-udp-close on a TCP fd must not silently drop it.
    let err = host.net_udp_close(tcp).expect_err("udp-close on tcp fd");
    assert!(matches!(err, HostError::InvalidArgument), "{err:?}");

    let udp = host.net_udp_create(0).expect("create udp");
    let err = host.net_tcp_close(udp).expect_err("tcp-close on udp fd");
    assert!(matches!(err, HostError::InvalidArgument), "{err:?}");

    // Original fds are still live and closable through the right op.
    host.net_tcp_close(tcp).expect("close tcp");
    host.net_udp_close(udp).expect("close udp");
}
