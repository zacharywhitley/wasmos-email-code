// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 4a — native end-to-end demo.
//
// End-to-end shape (loop closure between M2c and M3):
//
//   +--------------------+          +-------------------------+
//   | zenohd (external)  |   TCP    | m4a-demo (this binary)  |
//   | tcp/127.0.0.1:7447 | <======> | LinkManagerUnicastTcp   |
//   +--------------------+          |    ::new_link(...)      |
//                                   |            |            |
//                                   |            v            |
//                                   | Arc<dyn LinkUnicastTrait>|
//                                   |            |            |
//                                   |            v            |
//                                   | ExternalLinkRegistry    |
//                                   |   .register("ext/...",  |
//                                   |             link)       |
//                                   |            |            |
//                                   |            v            |
//                                   | zenoh::open(config)     |
//                                   |   config.connect =      |
//                                   |     ["ext/zenohd-tcp"]  |
//                                   |            |            |
//                                   |            v            |
//                                   | transport_external      |
//                                   |   ::new_link takes the  |
//                                   |   Arc back from the     |
//                                   |   registry, drives the  |
//                                   |   Init/Open FSM on it   |
//                                   +-------------------------+
//
// The TCP link is real upstream code (never our portable Link at all);
// the *session-open* runs through the `ext/` dispatch arm added by patch
// 0007. That proves the injection point is fidelity-preserving for real
// transports — which is the prerequisite for a wasm-side link
// (memory / wasi:sockets / browser ws) to work the same way.

#[cfg(not(feature = "native"))]
fn main() {
    // The `native` feature is default-on; disabling it removes every
    // upstream dep from the crate and reduces this binary to a stub.
    // Present so the crate still builds if a downstream turns `native`
    // off for the same shape as `zenoh-native-link-adapter` and
    // `zenoh-wasm-link-external`.
    eprintln!(
        "zenoh-wasm-m4a-demo was built with --no-default-features (feature `native` off). \
         Rebuild with the default `native` feature to run the demo."
    );
    std::process::exit(2);
}

#[cfg(feature = "native")]
mod demo {
    use std::sync::Arc;
    use std::time::Duration;

    use zenoh::key_expr::KeyExpr;
    use zenoh::Config;
    use zenoh_link_commons::{LinkManagerUnicastTrait, LinkUnicastTrait};
    use zenoh_link_external::ExternalLinkRegistry;
    use zenoh_link_tcp::LinkManagerUnicastTcp;
    use zenoh_protocol::core::EndPoint;

    /// The `tcp/...` endpoint the upstream `LinkManagerUnicastTcp` dials.
    /// Match this to whatever `zenohd` is bound to (the default `zenohd`
    /// listens on `tcp/[::]:7447`, which resolves for IPv4 clients).
    const ZENOHD_ENDPOINT: &str = "tcp/127.0.0.1:7447";

    /// The `ext/...` locator the caller places in `config.connect.endpoints`
    /// AND uses as the key when registering the pre-built link with
    /// `ExternalLinkRegistry`. Patch 0007's `LinkManagerUnicastExternal`
    /// looks up the full locator string verbatim, so registration and
    /// endpoint must match exactly.
    const REGISTRY_KEY: &str = "ext/zenohd-tcp";

    /// Publish key: put a payload here and observe it come back through
    /// our own subscriber on the wildcard below.
    const PUB_KEY: &str = "demo/m4a/echo";

    /// Wildcard subscriber that also matches `demo/m4a/echo`. The intent
    /// is to make the round-trip clearly a self-loop through zenohd
    /// rather than a same-session shortcut.
    const SUB_KEY: &str = "demo/m4a/**";

    /// How long to wait for zenohd to route our own put back to us.
    /// Anything more than a few hundred ms points at a network / config
    /// problem, not warmup. Five seconds gives some slack.
    const ECHO_TIMEOUT: Duration = Duration::from_secs(5);

    /// Small warmup between subscriber declaration and put. Without this
    /// the put often races the subscriber-declare interest and zenohd
    /// hasn't installed the route yet.
    const SUBSCRIBER_WARMUP: Duration = Duration::from_millis(200);

    /// Public entry point for the demo. `main()` (below) wraps this and
    /// maps the error into a process exit code.
    pub async fn run(dry_run: bool) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // ---------------- Step 1: real upstream TCP link ----------------

        // `LinkManagerUnicastTcp::new` demands a `NewLinkChannelSender`
        // (= `flume::Sender<LinkUnicast>`). It's normally supplied by
        // `TransportManager::new_link_manager_unicast`, which threads it
        // through to `accept_task` for accepted-listener notifications.
        // On the *outbound* `new_link` path (see
        // `upstream/zenoh/io/zenoh-links/zenoh-link-tcp/src/unicast.rs:247-285`)
        // the field is untouched. So we synthesize a bounded(0) channel,
        // hand the sender to the manager, and drop the receiver — nothing
        // ever sends into it because we never call `new_listener`.
        let (dummy_sender, _dummy_receiver) = flume::bounded(0);
        let tcp_manager = LinkManagerUnicastTcp::new(dummy_sender);

        // Parse `tcp/127.0.0.1:7447` into upstream's EndPoint shape. The
        // grammar is `<scheme>/<address>[?meta][#config]` per
        // `commons/zenoh-protocol/src/core/endpoint.rs:600-660`.
        let tcp_endpoint: EndPoint = ZENOHD_ENDPOINT
            .parse()
            .map_err(|e| format!("parse `{ZENOHD_ENDPOINT}`: {e}"))?;

        if dry_run {
            // Type-check the wiring without hitting the network. Everything
            // downstream would only fail once zenohd was reachable, so we
            // instead exercise construction and drop.
            eprintln!("[m4a-demo] --dry-run: LinkManagerUnicastTcp constructed OK");
            eprintln!("[m4a-demo] --dry-run: endpoint `{ZENOHD_ENDPOINT}` parses OK");
            eprintln!("[m4a-demo] --dry-run: registry key `{REGISTRY_KEY}` reserved");
            eprintln!(
                "[m4a-demo] --dry-run: skipping tcp dial + zenoh::open (no zenohd required)"
            );
            return Ok(());
        }

        eprintln!("[m4a-demo] Dialing `{ZENOHD_ENDPOINT}` via upstream LinkManagerUnicastTcp");
        let link_unicast = tcp_manager
            .new_link(tcp_endpoint)
            .await
            .map_err(|e| {
                format!(
                    "TCP dial to `{ZENOHD_ENDPOINT}` failed \
                     (is `zenohd` running and bound to that address?): {e}"
                )
            })?;

        // `LinkUnicast` derefs to `&Arc<dyn LinkUnicastTrait>`
        // (`io/zenoh-link-commons/src/unicast.rs:76-86`). Clone the Arc
        // out so the registry can own its own strong reference.
        let link_arc: Arc<dyn LinkUnicastTrait> = (*link_unicast).clone();
        eprintln!(
            "[m4a-demo] TCP link up: src={} dst={} mtu={} reliable={} streamed={}",
            link_arc.get_src(),
            link_arc.get_dst(),
            link_arc.get_mtu(),
            link_arc.is_reliable(),
            link_arc.is_streamed(),
        );

        // ---------------- Step 2: register in the shared registry ----------------

        // `ExternalLinkRegistry::shared()` returns a lazily-initialised
        // process-wide singleton (patch 0007). We `.register(...)` under
        // the same locator string we will place in `config.connect`;
        // `LinkManagerUnicastExternal::new_link` looks up by the full
        // `endpoint.to_locator().to_string()` (see
        // `upstream/zenoh/io/zenoh-links/zenoh-link-external/src/lib.rs`
        // `new_link` body added by patch 0007).
        ExternalLinkRegistry::shared().register(REGISTRY_KEY, link_arc);
        eprintln!("[m4a-demo] Registered link under key `{REGISTRY_KEY}` in shared registry");

        // ---------------- Step 3: build the zenoh config ----------------

        let mut config = Config::default();
        // `mode = client` — client mode is the only one that reaches
        // `connect_peers` cleanly without scouting or listener binding.
        config
            .insert_json5("mode", "\"client\"")
            .map_err(|e| format!("set mode: {e}"))?;
        // Point connect.endpoints at our external locator. The transport
        // manager will call `LinkKind::try_from(&endpoint)`, get
        // `LinkKind::External`, dispatch to `LinkManagerUnicastExternal`,
        // and hit the registry.
        config
            .insert_json5(
                "connect/endpoints",
                &format!("[\"{REGISTRY_KEY}\"]"),
            )
            .map_err(|e| format!("set connect.endpoints: {e}"))?;
        // Turn scouting off — client mode still consults it, and on a
        // machine without a working multicast group it just wastes time.
        config
            .insert_json5("scouting/multicast/enabled", "false")
            .map_err(|e| format!("disable multicast scouting: {e}"))?;
        config
            .insert_json5("scouting/gossip/enabled", "false")
            .map_err(|e| format!("disable gossip scouting: {e}"))?;

        // ---------------- Step 4: open the session ----------------

        eprintln!(
            "[m4a-demo] Opening zenoh session via transport_external path (client mode)..."
        );
        let session = zenoh::open(config)
            .await
            .map_err(|e| format!("zenoh::open failed: {e}"))?;
        eprintln!("[m4a-demo] Session open. zid={}", session.zid());

        // ---------------- Step 5: subscriber + put + echo ----------------

        let sub_key: KeyExpr<'static> = SUB_KEY
            .try_into()
            .map_err(|e: zenoh_result::Error| format!("SUB_KEY parse: {e}"))?;
        let sub = session
            .declare_subscriber(sub_key)
            .await
            .map_err(|e| format!("declare_subscriber: {e}"))?;
        eprintln!("[m4a-demo] Subscriber declared on `{SUB_KEY}`");

        // Give zenohd a beat to install the subscription route before we
        // put. Without this the put often loses the race.
        tokio::time::sleep(SUBSCRIBER_WARMUP).await;

        let payload = "hello from M4a";
        eprintln!("[m4a-demo] Put `{PUB_KEY}` = `{payload}`");
        session
            .put(PUB_KEY, payload)
            .await
            .map_err(|e| format!("put: {e}"))?;

        eprintln!(
            "[m4a-demo] Waiting up to {}s for echo through zenohd...",
            ECHO_TIMEOUT.as_secs()
        );
        let sample = tokio::time::timeout(ECHO_TIMEOUT, sub.recv_async())
            .await
            .map_err(|_| {
                format!(
                    "timed out after {}s waiting for the echo. \
                     Likely causes: zenohd is unreachable at `{ZENOHD_ENDPOINT}`, \
                     zenohd rejected the session (check `zenohd` logs), or the put \
                     went out but no route back exists.",
                    ECHO_TIMEOUT.as_secs()
                )
            })?
            .map_err(|e| format!("subscriber recv_async: {e}"))?;

        // Payload is a `ZBytes`; `try_to_string` returns `Cow<str>`.
        let received = sample
            .payload()
            .try_to_string()
            .map_err(|e| format!("payload not utf-8: {e}"))?
            .into_owned();

        if received != payload {
            return Err(format!(
                "payload mismatch: expected `{payload}`, received `{received}`"
            )
            .into());
        }

        eprintln!(
            "[m4a-demo] SUCCESS: subscriber received `{received}` on key `{}`",
            sample.key_expr()
        );

        // Best-effort clean session shutdown. `close()` returns a
        // resolvable, and errors here are cosmetic — the OS will reclaim
        // the socket either way.
        if let Err(e) = session.close().await {
            eprintln!("[m4a-demo] warning: session.close() returned {e:?}");
        }

        Ok(())
    }
}

#[cfg(feature = "native")]
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    zenoh::init_log_from_env_or("info");

    // Skip the network dial when the caller wants to compile-verify only.
    // Useful in the agent sandbox where we cannot run `zenohd`.
    let dry_run = std::env::args().any(|a| a == "--dry-run");

    match demo::run(dry_run).await {
        Ok(()) => {
            eprintln!("[m4a-demo] done");
        }
        Err(e) => {
            eprintln!("[m4a-demo] ERROR: {e}");
            std::process::exit(1);
        }
    }
}
