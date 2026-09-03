# WebSocket in case-1 (`wasi:http/proxy`) — feasibility & options

Status: investigation, no code changes proposed here.
Audience: contributors deciding whether to ship WebSocket support in the
`wasmos http serve` / `wasi:http/proxy` programming model.

## Summary

Case-1 (a guest that exports `wasi:http/proxy`, hosted by
`wasmos http serve` via `wasmtime-wasi-http` + hyper) **cannot terminate
a WebSocket entirely on its own** with any WIT surface that exists
upstream today. The world exports exactly one function —
`wasi:http/incoming-handler.handle(request, response-out)` — which is
strictly request/response: the guest returns after `response-out.set`
and the store is dropped. There is no interface, resource, or
convention in `wasi:http@0.2.x` (nor in the in-progress
`wasi:http@0.3.0` `service` / `middleware` worlds shipped inside
`wasmtime-wasi-http` 47.0.3) that lets the guest keep reading and
writing on the same TCP connection after emitting a 101. WebSocket in
this project therefore either (a) leaves the case-1 world (route to a
case-2b component that owns the duplex), (b) adds a bespoke `wasmos:*`
WIT world with an explicit frame-message API, (c) fakes a WebSocket by
long-polling, or (d) waits for upstream to standardize a wasi-native
answer. Recommendation is at the bottom.

## Upstream state — what WIT actually says today

Pins verified against
`~/.cargo/registry/src/index.crates.io-*/wasmtime-wasi-http-47.0.3/`:

### `wasi:http@0.2.12` — the world case-1 targets

Two interfaces relevant here:

- `types.incoming-body.%stream() -> result<input-stream>` and
  `types.outgoing-body.write() -> result<output-stream>` return
  `wasi:io/streams` handles, but they are **body streams** — the host
  reads them until EOF, wraps them in HTTP framing (chunked / content-
  length), and closes them at end-of-body. They are not a raw duplex
  view of the underlying socket.

- `incoming-handler.handle(request: incoming-request,
  response-out: response-outparam)` returns `()`. The `response-outparam`
  is consumed by `set(...)`, and the guest has no way to say "keep the
  socket around, I'm not done." The `response-outparam` resource does
  have `send-informational(status, headers)` under the
  `@unstable(feature = informational-outbound-responses)` gate, but that
  is for 1xx interim responses (100-Continue, 103 Early-Hints); it is
  not the 101 Switching Protocols escape hatch — sending 101 through it
  would just result in an interim informational and a subsequent normal
  response, not an upgraded connection.

There is no `hijack`, no `upgraded-stream`, no `on-upgrade`, no
convention to return a specific status/header combination that the
host interprets as "hand me the raw duplex."

### `wasi:http@0.3.0` (P3, in `wasmtime-wasi-http-47.0.3/src/p3/wit/`)

The service / middleware worlds re-shape the handler into
`handler.handle: async func(request: request) -> result<response,
error-code>` and give `request` / `response` `stream<u8>` body
contents plus a `future<result<option<trailers>, error-code>>` for
trailers. This is a cleaner shape for async but **still request/response
only**. No `upgrade`, no bidirectional post-response stream. The
`connect` variant is present in the `method` enum (as it has been since
0.2) but no upstream host is documented as materializing the CONNECT
tunnel back to the guest.

### Upstream proposal activity

`github.com/WebAssembly/wasi-http` was **archived on 2025-11-25**
(PR #209) — development has consolidated into the WASI Preview 3
timeframe. I found no open or merged proposal in that repo — nor any
Preview-3 WIT change in the wasmtime-wasi-http source tree — that
introduces a post-response duplex or a WebSocket-specific interface.
Any WASI-native answer for case-1 is at least one WIT-standards cycle
away, and would likely land alongside the broader P3 async story.

## Peer projects

### Spin — has WebSocket, does NOT ship it as `wasi:http/proxy`

Design ref: `spinframework/spin` `docs/content/sips/016-inbound-websockets.md`.

Spin defines a **bespoke `fermyon:spin` WIT** with three interfaces:

```wit
package fermyon:spin;

interface inbound-websocket-receive {
  handle-new:    func(token: string, request: incoming-request,
                                     response-out: response-outparam);
  handle-frames: func(token: string, frames: list<received-frame>);
}

interface inbound-websocket-send {
  send-frame: func(token: string, frame: frame) -> future-send-frame;
}

world inbound-websocket-handler {
  include wasi:http/proxy;
  export inbound-websocket-receive;
  import inbound-websocket-send;
}
```

Notable properties:

- The host runs the entire WebSocket protocol (framing, control-frame
  bookkeeping, close handshake). The guest only sees decoded frames.
- `handle-new` is invoked once per upgraded connection. If the guest
  emits a 101 through `response-out`, the host completes the upgrade;
  otherwise it treats the response normally.
- After upgrade, **each batch of received frames may hit a fresh
  component instance**. Continuity between frames is not preserved in
  the guest's linear memory — Spin explicitly optimizes for
  cluster-distributed dispatch, so state has to live in a Spin KV / DB
  binding, not in-guest.
- Outbound frames are made via an imported `send-frame` — the guest
  cannot just `write()` to the socket.

This is precisely option **B** from our list. It is a wholly custom WIT
world; a component built for Spin's WebSocket API does not run on any
other host without that host implementing `fermyon:spin/*`.

### wasmCloud — no `wasi:http/proxy` WebSocket path

Community meeting notes through 2026 (April 2026 WASI-P3 roadmap
meeting, February 2026 v2 templates meeting) show wasmCloud tracking
WASI P3 (`wasi:http/handler@0.3.0-rc-2026-03-15`) and separately
`wasi:sockets` as their TCP surface. Their answer to "I need a
long-lived duplex" is to use `wasi:sockets/tcp` from inside a
non-proxy component (analogous to our case-2a) — they do not have a
proxy-world-plus-WebSocket story.

### `wasmtime serve` — no WebSocket support

`wasmtime serve` hosts `wasi:http/proxy` (or the P3 `service` /
`middleware` worlds under `-Sp3`). It has no WebSocket flag, no
upgrade path, and no bespoke WebSocket interface: if the guest returns
a 101 the host just sends it as a normal response and closes the
connection at end-of-body. This matches what `wasmtime-wasi-http`
itself provides — nothing.

### Summary

Nobody in the ecosystem ships WebSocket **on a plain
`wasi:http/proxy` guest**. Spin's approach is a bespoke WIT extension
plus a per-frame invocation model. wasmCloud punts to `wasi:sockets`
outside the proxy world. wasmtime punts entirely.

## Options for wasmos-httpd

| Option | Where does WS live? | New WIT? | Guest changes | Host changes | Portability | LoC estimate |
|---|---|---|---|---|---|---|
| **A. Route WS to a case-2b component** | In a separate guest that exports `wasmos:http-duplex/server` | No | None — case-2b already handles WS | Add a per-route "kind" (`proxy` vs `duplex`) to `router.rs`; dispatch WS-upgrade requests to the duplex accept path with the already-handshaken TCP stream. | High: uses only interfaces we already ship. Two guests required per app. | ~200 LoC in `cli/src/serve.rs` + `router.rs`; no guest work. |
| **B. Bespoke `wasmos:websocket` world on the case-1 guest** | In the case-1 guest, but through a new WIT | Yes — mirror Spin's `handle-new` / `handle-frames` / `send-frame` shape | Guest must add `wasmos:websocket/*` exports | Host runs full WS protocol (tungstenite), invokes the new exports per handshake and per frame batch | Low: components only run on wasmos-httpd (or any host that implements the same bespoke world) | ~500 LoC host (WS engine + linker + per-batch invoke) + WIT + guest bindings + guest examples. |
| **C. Long-poll bridging** | Host maintains real WS to client, translates each frame into a POST to the guest and streams replies back | No | Guest handles POSTs with a session cookie | Host runs WS + a session table + per-frame HTTP dispatch | Highest: guest is a pure `wasi:http/proxy` component | ~400 LoC host, but latency and resource cost make this a lie about being a WebSocket |
| **D. Wait for upstream** | Nowhere yet | — | — | — | — | 0 |

### On option A: is it expressible today without touching `serve.rs`?

The task frames option A as "expressible today with existing
wasmos-httpd surface" and asks for a prototype at `demos/ws-case1/` if
so. It is only **partially** expressible.

Two mechanisms exist today that touch the boundary:

1. `wasmos http serve <case-1.wasm>` binds a TCP listener, drives hyper,
   dispatches every request to `wasi:http/proxy`. No branch for WS
   upgrade — a `Sec-WebSocket-Key`-carrying request is forwarded verbatim
   to the guest, which will emit either 200/404 or a well-formed 101
   that the host then flushes and closes the connection on.

2. `wasmos http serve-duplex <case-2b.wasm>` binds a TCP listener,
   hands each socket to the guest as a `wasi:io/streams` pair, and the
   guest owns HTTP + WS end-to-end.

There is no single-command wiring that says "for this route, run the
case-1 guest; for that route, run the case-2b guest." Combining them
today means:

- **Two-listener recipe (no new code, works today):** run
  `wasmos http serve <axum.wasm> --listen 127.0.0.1:8081` and
  `wasmos http serve-duplex <ws.wasm> --listen 127.0.0.1:8082`, then
  front both with nginx/Caddy that routes `/ws` to :8082 and the rest
  to :8081. This is the honest "expressible today" answer — but it's
  really "wasmos-httpd + external reverse proxy," not "case-1 with
  WebSocket."

- **Single-listener wiring (needs `serve.rs` changes):** add a per-
  route dispatch kind so `--routes routes.toml` can list both
  `wasi:http/proxy` components (`kind = "proxy"`, today's default) and
  `wasmos:http-duplex/server` components (`kind = "duplex"`), then
  detect WS upgrade in the request loop and take the duplex path
  before the proxy hand-off. This is doable — the router already
  selects targets by predicate, the case-2b runtime already exists —
  but the accept-loop rewiring lives in `serve.rs` and
  `serve_duplex.rs`, both of which this investigation cannot modify.

No prototype under `demos/ws-case1/` is included. The two-listener
recipe reduces to `demos/` cross-product that any operator can wire
with `nginx.conf`; capturing it here would be doc, not code. The
single-listener option is a stage-2 patch to `serve.rs` /
`router.rs` and belongs in that PR.

### On option B: what the WIT would look like

The Spin design maps almost cleanly onto our conventions. A minimal
version:

```wit
package wasmos:websocket@0.1.0;

interface types {
  use wasi:http/types@0.2.12.{incoming-request, response-outparam};

  variant frame {
    text(string),
    binary(list<u8>),
    ping(list<u8>),
    pong(list<u8>),
    close(option<close-frame>),
  }

  record close-frame { code: u16, reason: string }
}

interface receive {
  use types.{frame};
  use wasi:http/types@0.2.12.{incoming-request, response-outparam};

  handle-new:    func(token: string, request: incoming-request,
                                     response-out: response-outparam);
  handle-frames: func(token: string, frames: list<frame>);
}

interface send {
  use types.{frame};
  send-frame: func(token: string, frame: frame) -> result<_, string>;
}

world handler {
  include wasi:http/proxy@0.2.12;
  export receive;
  import send;
}
```

Cost pieces: (a) publish the WIT and generate bindings; (b) host-side
WS engine (~200 LoC on top of the tungstenite integration we already
have in `spike-case2b`); (c) a per-connection session table keyed by
token; (d) per-frame-batch component invocation (fresh `Store` or a
warm gateway store — same decision case-1 already made for HTTP). The
frame handling can borrow the entire codec from `spike-case2b/src/lib.rs`
lines 254-370; the only real new work is the invocation orchestration.

### On option C: why it's the worst of both worlds

Long-polling requires the host to maintain a real client-facing
WebSocket, a per-session queue, and a POST/GET translation layer to
the guest. Every inbound frame becomes an HTTP request; every outbound
message needs either an SSE-shaped GET or the guest polling on a
timer. The guest thinks it's writing HTTP; the client thinks it's on
a WebSocket; neither is wrong but the round-trip latency is HTTP-
request-shaped, and the resource cost per active connection is a
persistent HTTP dispatch loop. Ship this only if the constraint
"components must be pure `wasi:http/proxy`" is genuinely inviolable
and the workload can tolerate the latency.

## Recommendation

**Take option A on the roadmap, defer B/C until there is a concrete
customer.**

Option A is the honest "here is what we ship today, formalized" story.
It requires no new WIT, does not commit us to a bespoke component
world our components can't run anywhere else, and reuses the case-2b
spike verbatim. The cost is one accept-loop branch in `serve.rs` plus
a route-kind field in `router.rs` — an afternoon of work — plus the
UX admission that "WS in wasmos-httpd" means "one component for HTTP,
one component for WS, front them with our own router." That's the
same architectural split spin and wasmcloud have converged on
independently.

Option B is the right long-term answer if wasmos-httpd wants to be the
host that lets a single component speak both HTTP and WS through
`wasi:http/proxy` semantics. It is a real WIT-design commitment and a
maintenance surface — before writing it, we should have at least one
real app that wants this shape and cannot live with option A's split.

Option C is a fallback for a hypothetical customer who insists on a
pure `wasi:http/proxy` component. Not recommended pre-emptively.

Option D — waiting for upstream — is not zero-cost. A WASI-native
WebSocket interface is not on the visible WIT roadmap for P3, and
`wasi-http` was just archived. Waiting means having no WS answer for
the case-1 programming model for at least the next standards cycle.

## Verified against

- `~/.cargo/registry/src/index.crates.io-*/wasmtime-wasi-http-47.0.3/wit/deps/http.wit`
  (0.2.12 world exported by every case-1 component we ship).
- `.../wasmtime-wasi-http-47.0.3/src/p3/wit/deps/http.wit`
  (0.3.0 `service` / `middleware` — no upgrade, no duplex).
- `crates/spike-case2b/{Cargo.toml,src/lib.rs,wit/world.wit}` for the
  existing WS-via-guest path.
- `crates/cli/src/{serve.rs,serve_duplex.rs,router.rs,main.rs}` for
  the accept-loop and route-dispatch surface.
- Spin SIP 016 (`spinframework/spin`
  `docs/content/sips/016-inbound-websockets.md`).
- `github.com/WebAssembly/wasi-http` — archived 2025-11-25 (PR #209).
