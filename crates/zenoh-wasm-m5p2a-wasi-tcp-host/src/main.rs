// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — wasmtime host that round-trips the wasi-tcp
// link component. Retargeted at the Phase 2b `link-network-component`
// world (see docs/milestone-5-p2b-wit-split.md); no longer probes the
// removed `create-pair` trap because the WIT split means the
// wasi-tcp component's world does not declare `create-pair` at all.
// See docs/milestone-5-p2a-wasi-tcp-component.md for the Phase 2a
// design record.

//! Loads the wasi-tcp link component and drives its exported
//! `zenoh:runtime@0.1.0/link` + `.../link-network` interfaces
//! end-to-end.
//!
//! Scenario:
//!
//! 1. Spawn a background thread running a native `std::net::TcpListener`
//!    on `127.0.0.1:<ephemeral>`. The thread accepts one connection,
//!    echoes back whatever bytes arrive, and closes.
//! 2. Instantiate the wasi-tcp component in a fresh `wasmtime::Store`
//!    with a WASI context that grants network / TCP / DNS access.
//! 3. Call `link-network.connect("127.0.0.1:<port>")` — the component
//!    dials the peer via the wasip2 `wasi:sockets/tcp` interface.
//! 4. Probe metadata (`mtu`, `reliability`, `framing`, both address
//!    strings). Assert reliable + streamed + `u16::MAX` MTU + non-empty
//!    address strings on both ends.
//! 5. Write a small payload; verify the echo returns exactly what was
//!    sent.
//! 6. Close the link; verify a subsequent read reports
//!    `link-error::closed`.
//! 7. Drop the resource.
//!
//! Prior to the Phase 2b WIT split (see
//! docs/milestone-5-p2b-wit-split.md) this host also probed
//! `create-pair()` and asserted it trapped. That branch is gone
//! because the wasi-tcp component's `link-network-component` world
//! does not declare `create-pair` at all — the call site would fail
//! to compile rather than trap. That's the whole point of the split.
//!
//! On success the binary prints `wasi-tcp link roundtrip OK` and
//! exits 0.
//!
//! ## Why an in-process echo server rather than probing zenohd?
//!
//! The parent brief suggested a real `zenohd` at `127.0.0.1:7447` as
//! the peer. That works but it (i) adds an external-process
//! prerequisite for the test to run, (ii) can't verify byte-level
//! round-trip without also implementing enough of Zenoh's handshake to
//! reach the "peer echoes anything" state, and (iii) leaves the
//! test's "did close semantics work" branch untestable without more
//! upstream engineering. An in-process echo server sidesteps all
//! three: the test is self-contained, deterministic, and exercises
//! the same wasi:sockets/tcp code path the real-zenohd scenario would.
//!
//! If a real zenohd probe becomes valuable later, the
//! `try_zenohd_probe` helper below shows the shape.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use wasmtime::component::{Component, Linker, ResourceAny};
use wasmtime::error::Context;
use wasmtime::{bail, Config, Engine, Result, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Generate bindings for the exported world. Points at the same WIT
// package the component was compiled against, so the generated types
// match byte-for-byte. `world: "link-network-component"` selects the
// world that combines `interface link` (the shared resource type +
// methods) and `interface link-network` (`connect`). The generated
// `LinkNetworkComponent` binding exposes both interfaces via distinct
// accessor methods; see the call sites below.
wasmtime::component::bindgen!({
    path: "../../wit",
    world: "link-network-component",
});

/// Wasmtime store data — holds the WASI context so the component's
/// incidental WASI imports resolve, plus the resource table WASI uses.
struct HostState {
    ctx: WasiCtx,
    table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

/// Locate the built component artifact. Emits a helpful diagnostic if
/// it's missing — matches the shape Phase 1's host uses.
fn component_path() -> Result<std::path::PathBuf> {
    let this_crate = env!("CARGO_MANIFEST_DIR");
    // Note: wasm32-wasip2 (not wasip1). The Phase 2a component is built
    // with `--target wasm32-wasip2` because wasip1's std::net::TcpStream
    // is stubbed to Unsupported — see
    // library/std/src/sys/net/connection/wasip1.rs. Only wasip2's std
    // lowers TcpStream to real wasi:sockets/tcp imports.
    let candidate = std::path::Path::new(this_crate)
        .join("..")
        .join("zenoh-wasm-link-wasi-tcp-component")
        .join("target")
        .join("wasm32-wasip2")
        .join("release")
        .join("zenoh_wasm_link_wasi_tcp_component.wasm");
    if !candidate.exists() {
        bail!(
            "component artifact not found at {}\n\
             build it first:\n  \
             cargo component build --release --manifest-path \
             crates/zenoh-wasm-link-wasi-tcp-component/Cargo.toml \
             --target wasm32-wasip2",
            candidate.display()
        );
    }
    Ok(candidate.canonicalize()?)
}

/// Bind an ephemeral loopback port and spawn a background thread that
/// accepts one connection and echoes bytes back until EOF or a
/// caller-side shutdown. Returns the bound address for the guest to
/// dial. The thread joins itself when done; the caller only needs the
/// address.
///
/// The echo server accumulates all bytes it reads and echoes them back
/// in one write, then does another blocking read to catch the client's
/// close signal. That matches the round-trip our guest will exercise:
/// write → server-echo → read → close.
fn spawn_echo_peer() -> Result<(String, mpsc::Receiver<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .context("bind ephemeral loopback listener for the echo peer")?;
    let addr = listener
        .local_addr()
        .context("read peer listener local address")?
        .to_string();

    // Channel just to let the caller wait for the peer thread to
    // shut down cleanly (only used for diagnostics if the test hangs).
    let (done_tx, done_rx) = mpsc::channel();

    thread::Builder::new()
        .name("m5p2a-echo-peer".to_string())
        .spawn(move || {
            // Accept exactly one connection; the test uses a single
            // client and doesn't need a listen loop.
            match listener.accept() {
                Ok((mut stream, _peer)) => {
                    // Give the guest a moment to send; read whatever
                    // arrives in a single call (small payload so a
                    // single read is fine), echo it back, then wait
                    // for the client to close.
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = [0u8; 256];
                    if let Ok(n) = stream.read(&mut buf) {
                        // Echo whatever we received. Ignore errors —
                        // the client will decide if the round-trip
                        // succeeded.
                        let _ = stream.write_all(&buf[..n]);
                        let _ = stream.flush();
                    }
                    // Drain until close so the client's close signal
                    // has a chance to arrive.
                    let mut sink = [0u8; 32];
                    while let Ok(n) = stream.read(&mut sink) {
                        if n == 0 {
                            break;
                        }
                    }
                }
                Err(err) => {
                    eprintln!("[echo-peer] accept failed: {err}");
                }
            }
            let _ = done_tx.send(());
        })
        .context("spawn echo peer thread")?;

    Ok((addr, done_rx))
}

/// If a caller wants to also probe against a real zenohd instead of
/// the in-process echo peer, the shape lives here — currently unused,
/// documented as an example. See the module doc for why the primary
/// test path prefers the self-contained echo peer.
#[allow(dead_code)]
fn try_zenohd_probe(_addr: &str) -> bool {
    // TcpStream::connect on native — if this succeeds a zenohd (or
    // any TCP listener) exists at the given address. Returning true
    // does not imply a Zenoh handshake will succeed; the caller must
    // still handle the "peer immediately closes" path.
    TcpStream::connect_timeout(
        &_addr.parse().unwrap(),
        Duration::from_millis(200),
    )
    .is_ok()
}

fn main() -> Result<()> {
    // -----------------------------------------------------------------
    // 1. Wasmtime setup — engine, component, linker, WASI context.
    // -----------------------------------------------------------------
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).context("Engine::new")?;

    let path = component_path()?;
    let component = Component::from_file(&engine, &path)
        .with_context(|| format!("Component::from_file({})", path.display()))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    // wasi:sockets is included by `add_to_linker_sync` — the WASI 0.2
    // host bindings expose the full standard-set (cli, io, filesystem,
    // clocks, random, sockets). No extra registration is needed;
    // networking permission is granted per-store via the ctx builder.
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
        .context("add wasmtime-wasi to linker")?;

    // -----------------------------------------------------------------
    // 2. Spawn the peer BEFORE building the WasiCtx so we can address
    //    it in the "allow this peer" grant. In practice the ctx built
    //    below inherits the host network wholesale; we still bind
    //    first so we know a listener exists at the address the guest
    //    will try to dial.
    // -----------------------------------------------------------------
    let (peer_addr, _done_rx) = spawn_echo_peer()?;
    println!("[host] echo peer listening at {peer_addr}");

    // -----------------------------------------------------------------
    // 3. Build the WASI context with network + TCP + DNS access.
    //
    //    - inherit_network() grants the guest access to the host's
    //      network namespace (same shape wasmtime CLI's
    //      `-S inherit-network` gives).
    //    - allow_tcp(true) enables wasi:sockets/tcp — otherwise
    //      TcpStream::connect returns Unsupported.
    //    - allow_ip_name_lookup(true) enables DNS; we only pass a
    //      numeric address so this isn't strictly required, but it
    //      matches the wasmtime CLI `-S` grants the wasi-tcp crate's
    //      test config uses and keeps the demo generalizable.
    //
    //    Same grant set as the wasi-tcp crate's .cargo/config.toml
    //    runner incantation (`-S inherit-network -S tcp`).
    // -----------------------------------------------------------------
    let ctx = WasiCtxBuilder::new()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_network()
        .allow_tcp(true)
        .allow_ip_name_lookup(true)
        .build();
    let mut store = Store::new(
        &engine,
        HostState {
            ctx,
            table: ResourceTable::new(),
        },
    );

    let bindings = LinkNetworkComponent::instantiate(&mut store, &component, &linker)
        .context("instantiate wasi-tcp link-network-component")?;

    // -----------------------------------------------------------------
    // 4. Dial the peer through the exported `connect(...)`. Post-split,
    //    `connect` lives on the sibling interface `link-network`; the
    //    generated bindings expose it via `zenoh_runtime_link_network()`
    //    rather than the old `zenoh_runtime_link()`. The per-endpoint
    //    methods still live on `zenoh_runtime_link()` — same resource
    //    type, same ABI.
    // -----------------------------------------------------------------
    let link_iface = bindings.zenoh_runtime_link();
    let link_network_iface = bindings.zenoh_runtime_link_network();
    let link = link_network_iface
        .call_connect(&mut store, &peer_addr)?
        .map_err(|e| wasmtime::format_err!("connect({peer_addr}) failed: {e:?}"))?;
    println!("[host] connect() -> link resource dialed");

    // -----------------------------------------------------------------
    // 5. Metadata invariants. Reliable + streamed + u16::MAX MTU +
    //    address strings match what the underlying WasiTcpLink returns.
    // -----------------------------------------------------------------
    let link_ops = link_iface.link();
    let local = link_ops.call_local_address(&mut store, link)?;
    let remote = link_ops.call_remote_address(&mut store, link)?;
    assert!(!local.is_empty(), "local address must be non-empty");
    assert!(!remote.is_empty(), "remote address must be non-empty");
    assert_ne!(local, remote, "local != remote");
    assert_eq!(remote, peer_addr, "remote address matches dialed peer");
    println!("[host] address probe OK (local={local}, remote={remote})");

    let mtu = link_ops.call_mtu(&mut store, link)?;
    assert_eq!(mtu, u16::MAX, "wasi-tcp link advertises u16::MAX MTU");
    let reliability = link_ops.call_reliability(&mut store, link)?;
    assert!(
        matches!(
            reliability,
            exports::zenoh::runtime::link::Reliability::Reliable
        ),
        "TCP link is reliable"
    );
    let framing = link_ops.call_framing(&mut store, link)?;
    assert!(
        matches!(framing, exports::zenoh::runtime::link::Framing::Streamed),
        "TCP link is streamed"
    );
    println!("[host] metadata OK (mtu=u16::MAX, reliable, streamed)");

    // -----------------------------------------------------------------
    // 6. Round-trip a payload through the echo peer.
    //
    //    The echo peer reads whatever arrives in a single syscall and
    //    echoes it back. Because TCP is a byte stream (not a datagram),
    //    the peer's single read *may* return a partial payload if the
    //    guest's write happens to fragment across TCP segments. In
    //    practice, for a payload << MTU on loopback, this is one
    //    segment and the peer receives the whole payload at once. The
    //    guest's read below is likewise a single call; if it comes
    //    back short, we loop.
    // -----------------------------------------------------------------
    let ping = b"hello-wasi-tcp";
    let n = link_ops
        .call_write(&mut store, link, ping)?
        .map_err(|e| wasmtime::format_err!("write failed: {e:?}"))?;
    assert_eq!(n as usize, ping.len(), "write accepted full payload");
    println!("[host] wrote {n} bytes");

    // Drain until we've collected `ping.len()` bytes or hit an error.
    // Guarding against a short read on the peer's echo path.
    let mut collected: Vec<u8> = Vec::new();
    while collected.len() < ping.len() {
        let remaining = (ping.len() - collected.len()) as u32;
        let chunk = link_ops
            .call_read(&mut store, link, remaining)?
            .map_err(|e| wasmtime::format_err!("read failed: {e:?}"))?;
        if chunk.is_empty() {
            bail!(
                "peer returned zero-length read without EOF; \
                 got {} bytes so far, wanted {}",
                collected.len(),
                ping.len()
            );
        }
        collected.extend_from_slice(&chunk);
    }
    assert_eq!(collected.as_slice(), ping, "echoed bytes match sent bytes");
    println!(
        "[host] round-trip OK ({:?})",
        String::from_utf8_lossy(&collected)
    );

    // -----------------------------------------------------------------
    // 7. Close semantics. After close, the peer's echo path drains and
    //    the peer then closes its own side; the guest's next read
    //    reports `link-error::closed`.
    // -----------------------------------------------------------------
    link_ops
        .call_close(&mut store, link)?
        .map_err(|e| wasmtime::format_err!("close failed: {e:?}"))?;
    println!("[host] close() OK");

    // After a close on the guest side, the socket is half-shut; the
    // peer drains any residual bytes and closes. A subsequent read
    // must surface `link-error::closed`. Because the peer thread
    // hasn't necessarily finished its own read loop by the time we
    // observe this, we retry up to a few times before failing — this
    // mirrors the wasi-tcp crate's own `close_causes_peer_read_to_
    // signal_closed` shape.
    let mut saw_closed = false;
    for _ in 0..5 {
        match link_ops.call_read(&mut store, link, 16)? {
            Err(exports::zenoh::runtime::link::LinkError::Closed) => {
                saw_closed = true;
                break;
            }
            Ok(bytes) if bytes.is_empty() => {
                // Zero-length read without EOF is unusual on a blocking
                // socket; try again to give the peer time to close.
                thread::sleep(Duration::from_millis(50));
            }
            Ok(bytes) => {
                bail!(
                    "expected link-error::closed after close, got {} bytes: {:?}",
                    bytes.len(),
                    bytes
                );
            }
            Err(other) => bail!("expected link-error::closed, got {other:?}"),
        }
    }
    if !saw_closed {
        bail!("close did not propagate to peer read within retry budget");
    }
    println!("[host] close semantics OK — peer read returned link-error::closed");

    // -----------------------------------------------------------------
    // 8. Drop the resource cleanly.
    // -----------------------------------------------------------------
    link.resource_drop(&mut store)
        .context("resource_drop link")?;

    // No create-pair() probe post-split — the wasi-tcp component's
    // world does not declare `create-pair` at all, so there is no
    // trap to observe. That's the whole point of the Phase 2b WIT
    // split; the trap-stub and error-stub anti-patterns are gone.
    // See docs/milestone-5-p2b-wit-split.md.

    println!("wasi-tcp link roundtrip OK");
    Ok(())
}

/// (Kept for future re-use — currently unused.) Explicitly drop a
/// resource handle. `ResourceAny::resource_drop` is the direct-drop
/// entry point; the generated bindings expose it as a method on the
/// resource handle.
#[allow(dead_code)]
fn resource_drop(store: &mut Store<HostState>, r: ResourceAny) -> Result<()> {
    r.resource_drop(store).context("resource_drop")
}
