// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — wasmos host that round-trips the wasi-tcp
// link component. Retargeted at the Phase 2b `link-network-component`
// world (see docs/milestone-5-p2b-wit-split.md).
//
// 2026-09-28 — migrated off wasmtime::component::bindgen! + direct
// wasmtime types onto wasmos-runtime-api per the wasmos-bindgen arc
// (docs/design/runtime-abstraction/wasmos-bindgen-arc.md Slice 7).
// Sibling shape to m5p1-host, with network access granted via
// `WasiEnvironment::with_network()`.

//! Loads the wasi-tcp link component and drives its exported
//! `zenoh:runtime@0.1.0/link` + `.../link-network` interfaces
//! end-to-end. Spawns an in-process TCP echo peer to keep the test
//! self-contained.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, WasiEnvironment};
use wasmos_runtime_select::{RuntimeConfig, SelectedRuntime};

wasmos_runtime_bindgen_macro::bindgen!({
    path: "../../wit",
    world: "link-network-component",
});

fn component_path() -> Result<std::path::PathBuf> {
    let this_crate = env!("CARGO_MANIFEST_DIR");
    // wasm32-wasip2 — wasip1's std::net::TcpStream is stubbed to
    // Unsupported; only wasip2's std lowers to real wasi:sockets/tcp
    // imports.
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
/// accepts one connection, echoes bytes back, then drains until close.
fn spawn_echo_peer() -> Result<(String, mpsc::Receiver<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .context("bind ephemeral loopback listener for the echo peer")?;
    let addr = listener
        .local_addr()
        .context("read echo peer local_addr")?
        .to_string();
    let (done_tx, done_rx) = mpsc::channel();
    thread::Builder::new()
        .name("wasi-tcp-echo-peer".into())
        .spawn(move || {
            if let Ok((mut stream, _peer)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 256];
                if let Ok(n) = stream.read(&mut buf) {
                    let _ = stream.write_all(&buf[..n]);
                    let _ = stream.flush();
                }
                let mut sink = [0u8; 32];
                while let Ok(n) = stream.read(&mut sink) {
                    if n == 0 {
                        break;
                    }
                }
            }
            let _ = done_tx.send(());
        })
        .context("spawn echo peer thread")?;
    Ok((addr, done_rx))
}

/// Reference shape for a real-zenohd probe (unused; kept as
/// documentation).
#[allow(dead_code)]
fn try_zenohd_probe(_addr: &str) -> bool {
    TcpStream::connect_timeout(
        &_addr.parse().unwrap(),
        Duration::from_millis(200),
    )
    .is_ok()
}

#[tokio::main]
async fn main() -> Result<()> {
    // -----------------------------------------------------------------
    // 1. wasmos setup — runtime, component. WASI network access via
    //    `with_network()` covers wasi:sockets + DNS. The adapter
    //    wires the full wasi:* host set when `ctx.wasi.is_some()`,
    //    matching the wasmtime CLI `-S inherit-network -S tcp` grant.
    // -----------------------------------------------------------------
    let runtime =
        SelectedRuntime::new(RuntimeConfig::default()).context("SelectedRuntime::new")?;

    let path = component_path()?;
    let component = runtime
        .compile_component(
            ComponentSource::Path {
                path: path.clone(),
                name: Some("zenoh-wasm-link-wasi-tcp-component".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("compile_component({})", path.display()))?;

    // -----------------------------------------------------------------
    // 2. Spawn the peer BEFORE building the instance so the guest can
    //    dial a listener that's already accepting.
    // -----------------------------------------------------------------
    let (peer_addr, _done_rx) = spawn_echo_peer()?;
    println!("[host] echo peer listening at {peer_addr}");

    let wasi = WasiEnvironment::sandboxed()
        .inherit_stdout()
        .inherit_stderr()
        .with_network();
    let ctx = ExecutionContext::new().with_wasi(wasi);
    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .context("instantiate wasi-tcp link-network-component")?;

    let mut bindings = LinkNetworkComponent::new(&mut instance);

    // -----------------------------------------------------------------
    // 3. Dial the peer.
    // -----------------------------------------------------------------
    let mut link_network_iface = bindings.zenoh_runtime_link_network();
    let link = link_network_iface
        .call_connect(peer_addr.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("connect({peer_addr}) failed: {e:?}"))?;
    println!("[host] connect() -> link resource dialed");

    // -----------------------------------------------------------------
    // 4. Metadata invariants.
    // -----------------------------------------------------------------
    let mut link_ops = bindings.zenoh_runtime_link();
    let local = link_ops.call_link_local_address(link.clone()).await?;
    let remote = link_ops.call_link_remote_address(link.clone()).await?;
    assert!(!local.is_empty(), "local address must be non-empty");
    assert!(!remote.is_empty(), "remote address must be non-empty");
    assert_ne!(local, remote, "local != remote");
    assert_eq!(remote, peer_addr, "remote address matches dialed peer");
    println!("[host] address probe OK (local={local}, remote={remote})");

    let mtu = link_ops.call_link_mtu(link.clone()).await?;
    assert_eq!(mtu, u16::MAX, "wasi-tcp link advertises u16::MAX MTU");
    let reliability = link_ops.call_link_reliability(link.clone()).await?;
    assert!(matches!(reliability, Reliability::Reliable), "TCP link is reliable");
    let framing = link_ops.call_link_framing(link.clone()).await?;
    assert!(matches!(framing, Framing::Streamed), "TCP link is streamed");
    println!("[host] metadata OK (mtu=u16::MAX, reliable, streamed)");

    // -----------------------------------------------------------------
    // 5. Round-trip payload.
    // -----------------------------------------------------------------
    let ping = b"hello-wasi-tcp".to_vec();
    let n = link_ops
        .call_link_write(link.clone(), ping.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("write failed: {e:?}"))?;
    assert_eq!(n as usize, ping.len(), "write accepted full payload");
    println!("[host] wrote {n} bytes");

    // Drain until we've collected `ping.len()` bytes.
    let mut collected: Vec<u8> = Vec::new();
    while collected.len() < ping.len() {
        let remaining = (ping.len() - collected.len()) as u32;
        let chunk = link_ops
            .call_link_read(link.clone(), remaining)
            .await?
            .map_err(|e| anyhow::anyhow!("read failed: {e:?}"))?;
        if chunk.is_empty() {
            bail!(
                "peer returned zero-length read without EOF; got {} bytes so far, wanted {}",
                collected.len(),
                ping.len()
            );
        }
        collected.extend_from_slice(&chunk);
    }
    assert_eq!(collected.as_slice(), ping.as_slice(), "echoed bytes match sent bytes");
    println!("[host] round-trip OK ({:?})", String::from_utf8_lossy(&collected));

    // -----------------------------------------------------------------
    // 6. Close semantics.
    // -----------------------------------------------------------------
    link_ops
        .call_link_close(link.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("close failed: {e:?}"))?;
    println!("[host] close() OK");

    let mut saw_closed = false;
    for _ in 0..5 {
        match link_ops.call_link_read(link.clone(), 16).await? {
            Err(LinkError::Closed) => {
                saw_closed = true;
                break;
            }
            Ok(bytes) if bytes.is_empty() => {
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

    println!("wasi-tcp link roundtrip OK");
    Ok(())
}
