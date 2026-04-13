//! Experimental wasip3 variant of the TCP gateway.
//!
//! Only compiled for `target_env = "p3"`.  On any other target
//! (including the default `wasm32-wasip2` build on `main`), the
//! whole module is cfg'd out and callers see `None`.
//!
//! ## Scope
//!
//! This is a **one-shot HTTP fetch** — given a complete request
//! body (e.g. a `GET / HTTP/1.0\r\nHost: example.com\r\n\r\n`
//! blob) and a `(dst_ip, dst_port)`, it opens a wasi 0.3 TCP
//! socket, sends the bytes, drains the response into a single
//! `Vec<u8>`, and returns.  The whole sequence runs inside one
//! `wit_bindgen::rt::async_support::block_on` call on the outer
//! async-lifted task — which means the interpreter main loop is
//! frozen for the duration.
//!
//! Freezing the interpreter is OK here because the virtual clock
//! is instruction-counter driven (`crate::clock::now_ms()`) — no
//! instructions retire during the block, so guest virtual time
//! doesn't advance and no userspace timers fire.
//!
//! ## Why one-shot and not a full streaming proxy
//!
//! The wasi 0.3 TCP `send` and `receive` use `stream<u8>` /
//! `future<result<_, error-code>>` data I/O.  A real streaming
//! proxy needs the stream reader/writer pair to outlive a single
//! `block_on` call — which in turn requires spawning per-
//! connection background tasks via
//! `wit_bindgen::rt::async_support::spawn`.  Spawned tasks only
//! make progress when their enclosing task yields, and our
//! interpreter main loop currently never yields from sync Rust
//! code.  Adding periodic `yield_async().await` points to the
//! interpreter loop is the refactor needed to lift this
//! restriction; it's tracked in `docs/wasip3-migration.md`.
//!
//! Until that refactor lands, one-shot request/response is the
//! clean sync-from-async pattern we can actually execute: the
//! sync code collects all the guest's request bytes, hands them
//! to this module, and block_on runs the full wasi TCP
//! transaction to completion before returning control to the
//! interpreter.

#![cfg(target_env = "p3")]

use wasip3::sockets::types::{
    IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, TcpSocket,
};
use wasip3::wit_bindgen::rt::async_support::block_on;
use wasip3::wit_stream;

/// Maximum bytes we'll accept from a single remote before
/// truncating.  We buffer the entire response in memory inside
/// `block_on` before handing it to the caller, so the cap limits
/// peak memory per concurrent one-shot.  2 MiB is enough for
/// moderate HTML / JSON responses without letting a misbehaving
/// server exhaust memory.  The caller (`drive_oneshot_slot`)
/// then streams the buffered bytes into smoltcp's send buffer
/// across many ticks, so the per-smoltcp-socket 64 KiB send
/// buffer is no longer a ceiling on delivered response size.
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Perform a one-shot TCP fetch: open a connection to
/// `(dst_ip, dst_port)`, send `request` as a single write, drain
/// the response into a `Vec<u8>`, close the connection, and
/// return the bytes.  Returns `None` on any failure — the caller
/// is expected to fall back to the wasip2 path or drop the
/// connection.
pub fn fetch_oneshot(
    dst_ip: [u8; 4],
    dst_port: u16,
    request: Vec<u8>,
) -> Option<Vec<u8>> {
    block_on(async move {
        eprintln!(
            "tcp-gw-p3: fetch_oneshot {}.{}.{}.{}:{} ({} request bytes)",
            dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3], dst_port, request.len(),
        );

        // Create + bind + connect.  bind() is sync in wasi 0.3,
        // connect() is async and returns when the real TCP
        // handshake has completed.
        let sock = match TcpSocket::create(IpAddressFamily::Ipv4) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tcp-gw-p3: create failed: {e:?}");
                return None;
            }
        };
        let any = IpSocketAddress::Ipv4(Ipv4SocketAddress {
            port: 0,
            address: (0, 0, 0, 0),
        });
        if let Err(e) = sock.bind(any) {
            eprintln!("tcp-gw-p3: bind failed: {e:?}");
            return None;
        }
        let remote = IpSocketAddress::Ipv4(Ipv4SocketAddress {
            port: dst_port,
            address: (dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3]),
        });
        if let Err(e) = sock.connect(remote).await {
            eprintln!("tcp-gw-p3: connect failed: {e:?}");
            return None;
        }
        eprintln!("tcp-gw-p3: connected");

        // Send the request as a single stream write.  wasi 0.3
        // TCP `send` takes a `StreamReader<u8>` whose EOF signals
        // "end of send half-close".  We create a fresh stream,
        // start the send operation, write all the request bytes
        // into the writer, drop the writer to signal EOF, and
        // await the send completion future.
        let (mut writer, reader) = wit_stream::new::<u8>();
        let send_future = sock.send(reader);
        let leftover = writer.write_all(request).await;
        if !leftover.is_empty() {
            eprintln!(
                "tcp-gw-p3: write_all left {} bytes unflushed",
                leftover.len(),
            );
            return None;
        }
        drop(writer);
        match send_future.await {
            Ok(()) => {}
            Err(e) => {
                eprintln!("tcp-gw-p3: send future err: {e:?}");
                return None;
            }
        }
        eprintln!("tcp-gw-p3: request sent");

        // Drain the response.  receive() returns a stream of
        // bytes and a future that resolves when the peer closes
        // its send half.  `stream.next()` yields one byte at a
        // time (the stream element type is `u8`), which would be
        // excruciating for a 4 KiB HTTP reply — use `collect()`
        // to hoover up the entire stream into a Vec<u8> in one
        // call instead.
        let (stream, result_future) = sock.receive();
        let mut response = stream.collect().await;
        // The result future tells us whether the peer closed
        // cleanly or with an error.  Log but don't propagate;
        // partial responses are still useful.
        match result_future.await {
            Ok(()) => {}
            Err(e) => eprintln!("tcp-gw-p3: receive future err: {e:?}"),
        }
        // Enforce the response cap post-hoc.
        if response.len() > MAX_RESPONSE_BYTES {
            eprintln!(
                "tcp-gw-p3: truncating {}-byte response to {}",
                response.len(),
                MAX_RESPONSE_BYTES,
            );
            response.truncate(MAX_RESPONSE_BYTES);
        }
        eprintln!("tcp-gw-p3: got {} bytes from peer", response.len());
        Some(response)
    })
}
