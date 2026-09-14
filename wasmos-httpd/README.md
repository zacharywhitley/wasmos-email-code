# wasmos-httpd

WasmOS HTTP integration. Every HTTP protocol path in this repo is a real,
mature implementation — hyper for the wire, `wasi:http` for the structured
request/response, axum / wstd-axum on the application side — composed with
WasmOS-specific transport, session, routing, and observability code.

## Direction

Two distinct concerns share the name "WebAssembly HTTP server":

1. **A WebAssembly application that handles HTTP requests.** The host
   supplies structured `wasi:http` requests and responses; `wstd-axum`
   lets an axum `Router` run as a `wasi:http/proxy` component. This is
   the default WasmOS programming model — `crates/app-axum/` is the
   shape.

   ```
   host HTTP engine  →  wasi:http  →  application component
   ```

2. **An HTTP wire-protocol server running inside WebAssembly.** Two
   flavors, both live: **case-2a** (guest also owns TCP via `wasi:sockets`),
   **case-2b** (host owns TCP, hands byte streams to the guest). Both use
   hyper 1.11's HTTP/1 machinery, compiled to `wasm32-wasip2` and driven by
   `wstd`'s executor. Case-2b separates transport lifecycle (host-owned,
   WasmOS-scheduled) from protocol engine (baked into the component so it
   can migrate).

Both cases are runnable via the same CLI. Composition (routing, dynamic
mutation, static WAC linking), sessions (per-request cookie routing or
per-connection sticky routing), and observability (Prometheus metrics) sit
on top.

## Layout

```
crates/
├── app-axum/       Primary programming model. Axum Router as wasi:http/proxy
│                   component via wstd-axum. Build wasm32-wasip2.
├── spike-hyper/    Case-2 compile-check spike. Proves hyper 1.11's HTTP/1
│                   machinery compiles to wasm32-wasip2 with a hyper::rt
│                   Read+Write adapter. 3 tests (2 previously #[ignore]-d;
│                   root-caused + un-ignored in round 5).
├── spike-case2a/   Case-2a component. Hyper inside Wasm, guest binds TCP
│                   via wasi:sockets. ~523 LoC.
├── spike-case2b/   Case-2b component. Hyper inside Wasm, host hands duplex
│                   byte streams. ~244 KB artifact (no wasi:sockets in the
│                   guest, so smaller than case-2a).
├── registry/       In-process WasmOS service registry (trait + Registry).
│                   Backs wasmos registry serve.
└── cli/            The wasmos binary. See subcommands below.

demos/wac-compose/  Multi-component WAC composition demo — two leaves and a
                    router composed into one wasi:http/proxy artifact.

browser/            Service Worker adapter loading wasmos-app-axum via
                    wit-js-bindgen. Node smoke test (7 routes) proves the
                    same component runs in browser via the shim.
```

## Build

```bash
# Native binary
cargo build --release -p wasmos-cli

# Components — wasm32-wasip2, no cargo-component needed
cargo build --release -p wasmos-app-axum      --target wasm32-wasip2
cargo build --release -p wasmos-spike-case2a  --target wasm32-wasip2
cargo build --release -p wasmos-spike-case2b  --target wasm32-wasip2
```

## CLI surface

The `wasmos` binary has five subcommands under two groups.

### `wasmos http serve <component>` — case-1, fresh-store-per-request

Hosts a `wasi:http/proxy` component behind hyper + wasmtime-wasi-http.

```bash
wasmos http serve target/wasm32-wasip2/release/wasmos-app-axum.wasm
```

Flags: `--listen`, `--max-connections`, `--header-read-timeout-secs`,
`--keep-alive-timeout-secs`, `--metrics-listen ADDR:PORT` (Prometheus),
`--routes routes.toml` (static composition), `--route-control ADDR:PORT`
(runtime route mutation on top of --routes).

### `wasmos http gateway <component>` — case-1, per-session warm store

Same wire as `http serve` but resolves each request to a **session
identity** (Cookie `wasmos-session=X` → `X-Session-Id: X` → peer IP),
dispatches into a **warm** `wasmtime::Store` for that session. Same
session → same WASM memory → per-instance state persists.

```bash
wasmos http gateway target/wasm32-wasip2/release/wasmos-app-axum.wasm

# alice's /counter increments across requests: 1, 2, 3
for i in 1 2 3; do
  curl -s -H 'Cookie: wasmos-session=alice' http://localhost:8080/counter
done
```

Flags: `--session-idle-timeout-secs`, `--max-sessions` (LRU eviction),
`--session-cookie-name`, `--metrics-listen` (includes session lifecycle
metrics: `wasmos_sessions_live`, `wasmos_sessions_created_total`,
`wasmos_sessions_evicted_total{reason}`, `wasmos_session_mint_total`),
plus everything `serve` accepts.

When neither Cookie nor X-Session-Id is present, the gateway mints a
16-hex-char session id and returns `Set-Cookie: wasmos-session=<id>;
Path=/; SameSite=Lax` on the response, so the client's next request
routes back to the same warm store.

### `wasmos http serve-duplex <component>` — case-2b, host-owned TCP

Hosts a `wasmos:http-duplex/server` component. Host binds TCP; each
accepted connection is handed to the guest as a `(input-stream,
output-stream)` pair. The guest owns the HTTP protocol engine (hyper
compiled into the guest, driven over the wasi:io/streams).

```bash
wasmos http serve-duplex target/wasm32-wasip2/release/wasmos_spike_case2b.wasm
```

### `wasmos http gateway-duplex <component>` — case-2b, per-session warm

Same as `serve-duplex` but with a per-session warm `Store`, keyed by
**peer IP**. Different peers get isolated stores; same peer within the
idle window reuses its warm store across TCP connections.

Because the case-2b guest owns keep-alive, `serve(input, output)` runs
for the full duration of a TCP connection; same-session concurrent
connections serialize on the session mutex. Front with a sticky-routing
LB for real multi-user deployments.

### `wasmos registry serve <default-component>` — service registry + dynamic listeners

In-process WasmOS service registry with a JSON control plane. Spawns
`wasi:http/proxy` listeners on demand.

```bash
wasmos registry serve target/wasm32-wasip2/release/wasmos-app-axum.wasm

# Spawn a listener via the control plane
curl -X POST -H 'Content-Type: application/json' \
  -d '{"port":8091}' \
  http://localhost:9000/services/http-server/listeners
# → {"id":"l1","port":8091}
```

Control plane endpoints: `GET /services`, `GET /services/http-server/listeners`,
`POST /services/http-server/listeners`, `DELETE …/<id>`.

JS-handler modes (each spawn a listener bound to a user-supplied JS handler):

- `--dev-inline-js`: rquickjs, in-process. **Interim** — no per-session
  state, no migration, no capability isolation. POST body carries
  `{"port":N, "handler":"(req) => resp"}`.
- `--js-componentize`: `jco componentize` — user JS becomes a real
  `wasi:http/proxy` component, cached by BLAKE3 of source. Full
  WasmOS guarantees. Requires `jco` on PATH.

When both flags are set, `--js-componentize` wins.

The JS shim at `browser/src/registry-client.mjs` exposes
`wasmosHttp.serve({ port, handler? })`.

## Composition

Three ways to compose multiple components under one host:

| Approach | Command | Trade |
|---|---|---|
| Static routes | `wasmos http serve --routes routes.toml` | Simple; no runtime mutation |
| Dynamic routes | `wasmos http serve --routes ... --route-control ADDR:PORT` | Mutable via JSON control plane |
| Build-time WAC | `demos/wac-compose/build.sh` | Single-artifact; needs custom router-WIT |

Static routes.toml example:

```toml
default = "static"

[[component]]
name = "api"
path = "target/wasm32-wasip2/release/wasmos-app-axum.wasm"

[[component]]
name = "static"
path = "..."

[[route]]
match = "prefix"          # "prefix" | "host" | "host+prefix" | "glob"
prefix = "/api/"
target = "api"

[[route]]
match = "glob"
pattern = "/users/*/profile"
priority = 10             # optional; default 0. Higher wins first.
method = "GET"            # optional; default "*" (any method).
target = "api"

[[route]]
match = "glob"
pattern = "/users/*/profile"
method = "POST"           # same pattern, different method → different target
target = "api-writer"
```

Match kinds: `prefix` (path `starts_with`), `host` (exact `Host` header,
port stripped), `host+prefix` (both), `glob` (shell-style glob against
the request path via `globset`).

Tiebreak when multiple routes match: `(priority DESC, pattern-length
DESC)` — higher `priority` wins first, longer patterns win ties. Omitting
`priority` (default `0`) reproduces the classic longest-pattern-wins
behavior, so pre-priority routes.toml files behave identically.

Method filter (`method = "GET"|"POST"|"PUT"|"DELETE"|"PATCH"|"*"`, default
`"*"` = any) is a hard filter: a route pinned to `POST` simply doesn't
appear as a candidate for a `GET` request. Priority still wins across
the surviving candidates — a wildcard route at priority 10 beats a
`GET`-pinned route at priority 0 for a `GET` request. Omitting the field
keeps prior behavior byte-for-byte (pure superset).

**Mixing WebSocket + HTTP components** (round 16): `[[component]]` and
`[[route]]` entries take an optional `kind = "proxy" | "duplex"`. The
default is `"proxy"` — the `wasi:http/proxy` world hosted by hyper +
`wasmtime-wasi-http`, unchanged from before. `"duplex"` selects the
`wasmos:http-duplex/server` world (see `spike-case2b`): TCP is handed
raw to the guest, which runs its own hyper instance and drives the
HTTP protocol engine itself, including RFC 6455 WebSocket upgrades.

```toml
[[component]]
name = "ws-echo"
path = "target/wasm32-wasip2/release/wasmos_spike_case2b.wasm"
kind = "duplex"

[[route]]
match = "prefix"
prefix = "/ws"
target = "ws-echo"
kind = "duplex"
```

A `[[route]]`'s `kind` must match the target component's declared
`kind` — mismatches are rejected at load / `POST /router/routes` time.
When at least one duplex route is declared, `wasmos http serve` peeks
the request line + headers off each incoming HTTP/1.1 connection
before handing to hyper; a `GET` with `Upgrade: websocket` /
`Connection: upgrade` / `Sec-WebSocket-Key` targeting a duplex route
gets its raw TCP stream (with the peeked bytes prepended) handed to
the duplex guest, which runs the handshake and frame protocol
in-guest. Non-WS requests landing on a duplex route return `426
Upgrade Required` per RFC 6455 §4.4. WebSocket-over-HTTP/2 (Extended
CONNECT, RFC 8441) is not supported by the duplex path today — keep
`--http2 on` (both accepted) or `off` if you need the WS path. See
`demos/mixed-http-ws/` for a runnable end-to-end example.

**TOML gotcha**: put `default = "..."` *above* any `[[route]]` blocks or
TOML binds it to the last route.

The `--route-control` JSON API mirrors registry's control plane style:
`GET /router`, `POST/DELETE /router/{components,routes}`, `PUT /router/default`.
POST bodies accept the same `match`/`prefix`/`host`/`pattern`/`priority`/`method`/`kind`
fields; GET responses carry `priority`, `method`, and `kind` on every row
(unset `method` renders as `"*"`; unset `kind` renders as `"proxy"`).
Invalid method strings, mismatched kinds, and unknown match kinds are
rejected with `400`.

## Protocol support (HTTP/1.1 + HTTP/2)

Both `wasmos http serve` and `wasmos http gateway` accept HTTP/1.1 and
HTTP/2 on the same listener. The `--http2 on|off|only` flag (default
`on`) selects the negotiation policy:

- **`on`** (default): accept both. TLS clients negotiate via ALPN
  (server advertises `h2` then `http/1.1`, first shared wins); plain
  TCP clients that begin the connection with the RFC 7540 §3.5 preface
  (`PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n`, "prior knowledge") are dispatched
  as h2c.
- **`off`**: HTTP/1.1 only. ALPN advertises `http/1.1` alone; plain
  TCP dispatch skips preface detection entirely. Matches the
  pre-HTTP/2 behavior of this binary.
- **`only`**: HTTP/2 only. ALPN advertises `h2` alone (TLS clients
  without `h2` in their offer are rejected at handshake); plain TCP
  clients that don't send the preface are dropped without a response.
  Useful for perf / conformance experiments where every accepted
  connection must be HTTP/2.

The dispatched request reaches the same `wasi:http/proxy` component
regardless of which wire protocol was negotiated — hyper handles HPACK
header compression, stream multiplexing, and flow control on the h2
path, so no guest change is needed. The startup log line includes
`http2=on|off|only` so operators can confirm the mode reached the
dispatcher.

**WebSocket caveat**: HTTP/2 does not use the HTTP/1.1 `Upgrade:`
handshake — it uses Extended CONNECT per RFC 8441. The case-2b /
`spike-case2b` WebSocket path is HTTP/1.1-only today; keep `--http2
on` (both protocols accepted, WebSocket clients keep picking HTTP/1.1)
or set `--http2 off` if you depend on it. RFC 8441 support in the
guest is a separate follow-up.

## TLS

Two ways to terminate TLS on `wasmos http serve` / `wasmos http gateway`.
Both listeners speak HTTP/1.1 and HTTP/2 over TLS by default (ALPN
advertises `h2` then `http/1.1`; see `--http2` above to change);
either path fails startup if partially configured rather than surfacing
a runtime crash.

### Bring-your-own PEM

```bash
wasmos http serve app.wasm --tls-cert /etc/wasmos/fullchain.pem --tls-key /etc/wasmos/key.pem
```

Both flags are required together. On Unix, `SIGHUP` triggers an atomic
in-place re-parse of the two files, so a cron-driven cert rotator
(certbot, cert-manager, etc.) can rotate without dropping in-flight
sessions. On parse error the previous config stays in place and the
server keeps serving on the last-known-good cert.

### Automated ACME (Let's Encrypt et al.)

```bash
wasmos http serve app.wasm \
  --listen 0.0.0.0:443 \
  --acme-domain www.example.com \
  --acme-domain example.com \
  --acme-email admin@example.com \
  --acme-tos-agree
```

- Uses **TLS-ALPN-01** by default on the same listener — no companion
  port-80 listener. The ACME validator hits your `--listen` socket with
  an `acme-tls/1` ClientHello; our resolver answers with the challenge
  cert and defers real traffic to `http/1.1`. Great for non-wildcard
  certs on a public port-443-reachable host. Note that the ACME path
  currently advertises `http/1.1` only after the challenge completes —
  the `--http2` flag applies to the PEM-cert path (`--tls-cert` /
  `--tls-key`) and the plain-TCP path today, not to ACME-issued certs.
- `--acme-tos-agree` is a required explicit opt-in — every RFC 8555
  CA publishes Terms of Service that the ACME account must accept.
  Review the CA's TOS at their directory endpoint before passing this
  flag.
- `--acme-directory <URL>` overrides the default (Let's Encrypt
  production). Use `https://acme-staging-v02.api.letsencrypt.org/directory`
  for staging (untrusted certs, higher rate limits) while shaking out a
  deployment.
- `--acme-cache-dir <PATH>` (default `./.wasmos/acme/`) persists the
  account key and issued leaf. Mount a durable volume there in
  production — otherwise a restart loop burns Let's Encrypt's account/
  order rate limits.
- Renewal is automatic: the resolver re-orders at roughly 2/3 of the
  leaf's validity window and installs the new cert in place, no
  restart or signal needed.
- Mutually exclusive with `--tls-cert`/`--tls-key`; setting both is a
  startup error.

#### DNS-01 challenge (wildcards, hosts unreachable on port 443)

`--acme-challenge dns` switches from TLS-ALPN-01 to DNS-01. Required
for:

- **Wildcard certs** (`*.example.com`) — the ACME spec restricts
  wildcard issuance to DNS-01. Passing `--acme-domain *.example.com`
  without `--acme-challenge dns` is a startup error.
- **Hosts that aren't publicly reachable on port 443** — an
  internal-only service can still get a public cert if its
  operator controls the zone's nameserver.

Two providers ship in-tree today. Adding a third is one file under
`crates/cli/src/acme_dns/` plus one arm in the provider match.

##### Cloudflare (fully automated)

```bash
wasmos http serve app.wasm \
  --listen 10.0.0.1:8443 \
  --acme-domain '*.example.com' \
  --acme-domain example.com \
  --acme-email admin@example.com \
  --acme-tos-agree \
  --acme-challenge dns \
  --acme-dns01-provider cloudflare \
  --acme-dns01-cloudflare-api-token <token>
```

- Token comes from the Cloudflare dashboard, scoped to
  `Zone.DNS:Edit` on exactly the zones you want automated. Global API
  keys are not accepted — the scoped-token path is the current
  recommendation and forcing it eliminates a class of over-privileged-
  credential incidents.
- If `--acme-dns01-cloudflare-api-token` is omitted, `CLOUDFLARE_API_TOKEN`
  is consulted as a fallback — the same variable Cloudflare's own
  `flarectl` and Terraform provider read, so operators keep their
  existing muscle memory.
- Wire flow per challenge: `GET /zones?name=<zone>` to resolve the
  zone ID, `POST /zones/<id>/dns_records` to create the
  `_acme-challenge.<name>` TXT record (60s TTL), wait ~20s for global
  propagation, then `DELETE` after the CA finishes validation.

##### Manual (I don't have a supported provider)

```bash
wasmos http serve app.wasm \
  --listen 10.0.0.1:8443 \
  --acme-domain '*.example.com' \
  --acme-email admin@example.com \
  --acme-tos-agree \
  --acme-challenge dns \
  --acme-dns01-provider manual \
  --acme-dns01-manual
```

- Prints the FQDN + value to stderr, then blocks on stdin for the
  operator to press ENTER once the TXT record is live and globally
  propagated.
- The `--acme-dns01-manual` flag is **explicitly required** — a
  non-interactive deployment (systemd, k8s, CI) that picks
  `--acme-dns01-provider manual` without it would silently block
  forever on `read_line`. The flag exists purely to force the
  operator to acknowledge that a human will be at the terminal.
- Refuses to run if stdin is not a TTY, even with the opt-in flag —
  same silent-deadlock rationale.
- Delete after validation is a printed hint only (non-blocking); the
  operator cleans up on their own schedule.

##### Delivery status

The DNS-01 flag surface + provider abstraction (Cloudflare + Manual)
ship in this build; the ACME state-machine driver that actually
issues certs via DNS-01 lands in a follow-up (requires migrating
from `rustls-acme` to `instant-acme` — the former does not support
DNS-01 as of its current version). Running with `--acme-challenge dns`
today errors at startup with an "issuance driver not yet wired"
message. All flag validation runs regardless of the driver, so
operators can iterate on the configuration ahead of the wiring.

## Browser

`browser/` runs the axum component in a Service Worker via wit-js-bindgen.
Uses the `--auto-alias-wasi` flag in the local `~/git/wit-js-bindgen`
checkout to satisfy WASI multi-patch-version imports.

```bash
cd browser && npm test    # runs all three Node suites: 22 tests
```

## Test running

```bash
# All Rust — 74 tests
cargo test --workspace

# All JS — 22 tests
for t in node-smoke registry-smoke gateway-stress; do
  node --test browser/test/${t}.mjs
done
```

Rust breakdown: 67 cli (router unit tests, gateway session-id fuzz cases,
metrics, plus phase-0 JS handler tests, plus case-2b integration) + 4
registry + 3 spike-hyper.

JS breakdown: 7 node-smoke (axum surface end-to-end through wit-js-bindgen),
6 registry-smoke (registry control plane + JS shim), 9 gateway-stress
(session isolation + LRU + concurrent load + keep-alive Cookie re-parsing).

## History

The pre-pivot iteration (M1–M6) built a WasmOS-native HTTP stack from
scratch — an HTTP/1.1 codec in Rust, an in-Wasm component running it above
`wasi:io/streams`, a tokio-based CLI dispatching TCP into that component,
a per-session gateway with warm stores, and an in-process service registry
with a JSON control plane. Everything ran green but the architectural
premise was inverted: `wasi:http` exists precisely so the host owns
protocol framing. The custom HTTP/1 codec was the wrong first thing.

The pivot deleted the custom codec (`crates/http1/`, `crates/http-server/`,
the M1 `http-core` component, the pre-pivot serve/gateway/registry
subcommands), kept the M5 Service Worker adapter (already the right
shape), rebuilt everything on hyper + wasmtime-wasi-http, then extended:
per-session dispatch (case-1 cookie routing), case-2a (in-Wasm hyper with
guest-owned TCP), case-2b (in-Wasm hyper with host-owned TCP), composition
(static routes, dynamic route control, WAC), JS handlers (rquickjs
in-process for dev + ComponentizeJS-cached components for production),
observability (Prometheus for serve + gateway), and session flexibility
(configurable cookie name).

The direction spec is closed: both cases live, both dispatch patterns
(fresh vs warm), both routing patterns (static vs dynamic), both JS
modes (dev vs production), and every architectural decision has a
concrete answer in the tree.
