# M8 bisection reproducer — Firefox vs. Chromium WebSocket / RTCPeerConnection interaction

See `docs/milestone-8-webrtc-two-browser.md` §1 for the full write-up.

## What this tests

M7's retro (`docs/milestone-7-webrtc-transport.md` §5) attributed a
two-browser signalling failure to a Firefox-headless bug where a
socket's WebSocket `message` events stopped firing after
`new RTCPeerConnection(...)` was constructed on that page.

This directory tries to reproduce that failure in both Firefox and
Chromium, in two shapes: an active-trigger shape where the client
sends a message post-ctor and expects a server reply, and a passive
shape where the server-side reply arrives on its own and the client
just waits.

## Files

* `ws-echo-server.mjs` — zero-dep Node WS echo server. Serves both
  HTML pages plus a WS `/echo` endpoint. Long-running until SIGINT.
* `repro.html` — active-trigger reproducer.
* `repro-passive.html` — passive-recv reproducer (closer to M7's
  peer-B shape: waiting for a message with RTCPeerConnection
  already constructed).
* `run-firefox.mjs` — drives a Firefox headless session against
  a running geckodriver on `GECKODRIVER_URL`. Polls the driver
  log every 2s.
* `run-chrome.mjs` — spawns Chrome headless with
  `--remote-debugging-port`, drives via CDP (see
  `../harness/orchestrator.mjs` for the same pattern).
* `cdp-client.mjs` — zero-dep CDP client used by `run-chrome.mjs`.

## How to run

```sh
# Terminal 1 — long-running WS + HTTP server on port 9987
node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/ws-echo-server.mjs

# Terminal 2 — Firefox needs a live geckodriver
geckodriver --port 4445 &
GECKODRIVER_URL=http://127.0.0.1:4445 \
    BISECT_PAGE=/repro.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-firefox.mjs
GECKODRIVER_URL=http://127.0.0.1:4445 \
    BISECT_PAGE=/repro-passive.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-firefox.mjs

# Terminal 3 — Chrome via CDP (no chromedriver needed)
BISECT_PAGE=/repro.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-chrome.mjs
BISECT_PAGE=/repro-passive.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-chrome.mjs
```

Both drivers set the browser page title to `RECV-OK` on success or
`RECV-SUPPRESSED` if the post-ctor message never arrives. The
server also prints a JSON REPORT for every browser run.

## Result (M8 baseline)

All four combinations (Firefox 141 / Chromium 150, active / passive)
report `RECV-OK`. The M7 Firefox suppression bug is not observable
in current headless builds via either shape.
