//! Experimental wasip3 variant of the UDP gateway.
//!
//! This is the first real use of the `wasip3` crate on this branch.
//! It's a scoping experiment — no existing code path calls into
//! here yet.  The goal is to:
//!
//!   1. See whether adding wasip3 bindings changes the
//!      `wasi:sockets/*` import version in the produced component
//!      (currently everything still lowers to `@0.2.9`).
//!
//!   2. Compare the API shape of wasip3's `UdpSocket::{create,
//!      bind, connect, send, receive}` to wasip2's much chattier
//!      `create_udp_socket / start_bind / finish_bind / stream /
//!      check_send / send / receive`.
//!
//!   3. Decide whether `wit_bindgen::rt::async_support::block_on`
//!      gives us a clean sync-over-async bridge from our
//!      synchronous interpreter main_loop, without leaking
//!      wall-clock time the way wasip2's blocking poll did.
//!
//! The body is intentionally trivial: create a UDP socket, bind
//! it to the any-address, immediately drop it.  That's enough to
//! pull the `wasi:sockets@0.3.*` imports into the generated
//! component so we can inspect them with
//! `wasm-tools print --skeleton`.

#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
pub fn probe() {
    use wasip3::sockets::types::{
        IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, UdpSocket,
    };

    let sock = match UdpSocket::create(IpAddressFamily::Ipv4) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("udp-gw-p3: create failed: {e:?}");
            return;
        }
    };
    let any = IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port: 0,
        address: (0, 0, 0, 0),
    });
    if let Err(e) = sock.bind(any) {
        eprintln!("udp-gw-p3: bind failed: {e:?}");
        return;
    }
    eprintln!("udp-gw-p3: socket bound and dropped (probe)");
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
pub fn probe() {}
