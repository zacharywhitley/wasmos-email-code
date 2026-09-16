//! Experimental wasip3 variant of the UDP gateway.
//!
//! Uses the `wasip3` crate's async `UdpSocket::{send, receive}`
//! methods (wasi 0.3 RC) instead of the old wasip2
//! `start_bind / finish_bind / stream / check_send / send` dance,
//! and drives the async work from sync code via
//! `wit_bindgen::rt::async_support::block_on`.
//!
//! The wasip3 UDP surface is dramatically smaller than wasip2's —
//! only `create / bind / connect / disconnect / send / receive /
//! get_local_address / get_remote_address / get_address_family /
//! get_*_buffer_size`.  `send` and `receive` are real `async fn`s
//! returning `Result<..., ErrorCode>` directly, no StreamReader /
//! FutureReader plumbing on the caller side.
//!
//! ## Why this doesn't steal time from the guest clock
//!
//! `block_on` blocks the wasm main thread on wasi's
//! `waitable-set.wait` until the inner future completes.  During
//! that block, the guest x86 interpreter retires zero instructions,
//! so `crate::clock::now_ms()` — which is driven by the instruction
//! counter — doesn't advance at all.  The HALT fallback wall-clock
//! arm does see wall time pass, but only when the guest is
//! genuinely idle (HLT) and at a small capped rate.  So a long
//! real-world DNS round trip looks like "zero guest time" to
//! userspace — the same property `with_clock_frozen` provided
//! for wasip2 calls.
//!
//! ## Scope
//!
//! One-shot request/response for a single UDP datagram.  Same
//! shape as the wasip2 `forward_udp` on main — the only reason
//! it lives in a separate module is so we can A/B them.

use super::udp_gateway::UdpFrame;

/// Reply-wait deadline for an in-flight DNS response / UDP
/// round-trip.  5 seconds gives Google/Cloudflare DNS plenty of
/// room even on slow links; any longer and the guest's own
/// userspace timeout wins first.
#[cfg(target_env = "p3")]
const REPLY_TIMEOUT_SECS: u64 = 5;

/// Forward `info` through wasi:sockets/udp@0.3.*.  Returns the
/// reply bytes on success, or `None` on any failure path
/// (including reply-timeout).  Errors are logged to stderr so
/// the operator can see which stage of the pipeline broke.
pub fn forward_udp(info: &UdpFrame) -> Option<Vec<u8>> {
    // Stub path for every target *other than* wasm32-wasip3 —
    // either we're on the host (unit tests), or we're building
    // the wasip2 binary on this branch where the wasip3 crate
    // isn't even in the linker input.  Returning `None` makes
    // the caller fall back to the wasip2 forwarder.
    #[cfg(not(target_env = "p3"))]
    {
        let _ = info;
        return None;
    }
    #[cfg(target_env = "p3")]
    {
        use wasip3::clocks::monotonic_clock::wait_for;
        use wasip3::sockets::types::{
            IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, UdpSocket,
        };
        use wasip3::wit_bindgen::rt::async_support::block_on;

        // `Duration` in wasi 0.3 is a `u64` type alias for
        // nanoseconds.  5 s = 5 * 1_000_000_000 ns.
        const REPLY_TIMEOUT_NS: u64 = REPLY_TIMEOUT_SECS * 1_000_000_000;

        // `block_on` requires a `'static` future, so move `info`
        // into owned fields up front rather than borrowing it.
        let dst_ip = info.dst_ip;
        let dst_port = info.dst_port;
        let payload = info.payload.clone();

        block_on(async move {
            let sock = match UdpSocket::create(IpAddressFamily::Ipv4) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("udp-gw-p3: create failed: {e:?}");
                    return None;
                }
            };
            let any = IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: 0,
                address: (0, 0, 0, 0),
            });
            if let Err(e) = sock.bind(any) {
                eprintln!("udp-gw-p3: bind failed: {e:?}");
                return None;
            }
            let remote = IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: dst_port,
                address: (dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3]),
            });
            if let Err(e) = sock.connect(remote) {
                eprintln!("udp-gw-p3: connect failed: {e:?}");
                return None;
            }
            // Send: data + None (connected mode)
            if let Err(e) = sock.send(payload, None).await {
                eprintln!(
                    "udp-gw-p3: send to {}.{}.{}.{}:{} failed: {e:?}",
                    dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3], dst_port,
                );
                return None;
            }
            // Receive with a bounded timeout via a race between the
            // `receive()` future and a `wait_for` timer.  Both
            // branches lift their result into an `Option` so
            // futures_lite::future::race can unify the output types.
            let recv_fut = async {
                match sock.receive().await {
                    Ok((bytes, _from)) => Some(bytes),
                    Err(e) => {
                        eprintln!("udp-gw-p3: receive failed: {e:?}");
                        None
                    }
                }
            };
            let timeout_fut = async {
                wait_for(REPLY_TIMEOUT_NS).await;
                eprintln!(
                    "udp-gw-p3: reply from {}.{}.{}.{}:{} timed out",
                    dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3], dst_port,
                );
                None
            };
            futures_lite::future::race(recv_fut, timeout_fut).await
        })
    }
}
