# demos/mixed-http-ws — one process, HTTP + WebSocket

End-to-end demo of the round-16 `kind = "proxy" | "duplex"` routing
story. Boots **one** `wasmos http serve --routes routes.toml` process
hosting **two** components at once:

- A `wasi:http/proxy` component (`wasmos-app-axum`) serving `/api/*`.
- A `wasmos:http-duplex/server` component (`wasmos-spike-case2b`)
  serving `/ws` as a WebSocket echo endpoint.

The routing decision (which component sees each request) happens
inside `wasmos`. See `docs/design/ws-case1.md` for the design
tradeoff — Option A: two components per app, dispatched by kind.

## How the dispatch works

```
                            wasmos http serve --routes routes.toml
                                          │
                              TCP accept + WS-upgrade sniff
                                (only when routes.toml
                                 declares ≥ 1 duplex route)
                                          │
                     ┌────────────────────┴────────────────────┐
                     │                                         │
       WS upgrade → kind = "duplex" route              everything else
                     │                                         │
                     ▼                                         ▼
           raw TCP handoff to case-2b                     hyper's
        (peeked bytes replayed as prefix)           service_fn dispatch
                     │                                         │
                     ▼                                         ▼
          wasmos:http-duplex/server                     wasi:http/proxy
              guest hyper does                             per-request
              RFC 6455 handshake                          fresh Store
```

A `GET /ws` **without** the RFC 6455 upgrade headers matches the
duplex route but isn't a WebSocket request, so `wasmos` returns
`426 Upgrade Required` with `Upgrade: websocket, Connection: upgrade`
per RFC 6455 §4.4.

## Prerequisites

- `rustup target add wasm32-wasip2` (or let `smoke.sh` build for you)
- A WebSocket client to exercise the echo: either
  [`websocat`](https://github.com/vi/websocat) (`cargo install websocat`)
  or the Python `websockets` package (`pip install websockets`). If
  neither is installed, `smoke.sh` skips the frame-echo check and
  still asserts the HTTP + 426 paths.

## Run it

```bash
./smoke.sh
```

Expected trailing output:

```
mixed-http-ws demo OK
```

## Files

- `routes.toml` — one `[[component]]` per world plus one
  `[[route]]` per prefix. Both entries carry an explicit
  `kind = "proxy"` / `kind = "duplex"`; omitting the field would
  default to `proxy` (the pre-round-16 behavior).
- `smoke.sh` — builds, boots the server, and asserts the four
  behavior contracts (proxy 200, duplex 426, WebSocket echo,
  unrouted 404).
