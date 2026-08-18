# wasi:http handler — implementation gap and design proposal

**Status: Decided and wired. Route C (HTTP as a wasmos:runtime
capability). See
`wasmos/docs/adr/ADR-0003-http-as-runtime-capability.md` (2026-07-25).**

The rest of this document preserves the original route audit for
context; the recommendation section (§Recommendation) has been
superseded by ADR-0003, which rejects both routes A and B in favour of
a third route — HTTP as an optional `wasmos:runtime/http@0.2.0`
capability. Same three-tier pattern as timers: sync-WIT + native impl
per backend + guest-side async facade in `wasi-p3-async`.

Step 7 of the ADR's rollout (~120 LOC, plumbing only) has landed:
`crates/wasi-p3-http-cm/src/lib.rs::dispatch` pulls the request body,
calls `wasmos:runtime/http/fetch`, buffers the response, and hands it
back through the wasi:http `response` resource. `handler.handle` and
`client.send` share this body per ADR-0003. Body cap is 16 MiB; the
default timeout is 30s (extractable via an `x-timeout-ms` header until
canonical `request-options`/capability-config plumbing lands). Only
useful once step 2 (a wasmtime backend of the cap) is provisioned in
the host.

---

**Original status: Deferred. HIGH confidence — the two feasible routes are both
blocked on primitives that do not yet exist.**

`wasi-p3-http-cm`'s `handler.handle` and `client.send` return
`error-code::internal-error("scaffold-only …")`. This document explains
why no real dispatch has landed, what the two implementation routes
look like, and what needs to exist before each becomes viable.

## Audit — the leaf-op surface, as of today

`wit/host-primitives.wit` is the full set of WASI-agnostic leaves the
guest crates are allowed to call. Grepping the file for anything
network-shaped:

| Category | Leaves present |
|---|---|
| clocks | `clock-monotonic-now-ns`, `clock-wall-now-ns`, `clock-monotonic-resolution-ns` |
| random | `random-get-bytes` |
| env / args / exit | `args-*`, `env-*`, `proc-exit` |
| stdio | `stream-stdin-read`, `stream-stdout-write`, `stream-stderr-write` |
| filesystem | `fs-open`, `fs-read`, `fs-write`, `fs-close`, `fs-stat`, `fs-preopen-count`, `fs-preopen-name` |
| **network** | **none — no `host-socket-*`, no `host-http-*`, no `host-dns-*`.** |

Corroborating evidence:

- `crates/wasi-p3-sockets/src/lib.rs` (the sibling portable crate) is
  a scalar-shim stub. Every entry point returns
  `ERRCODE_NOT_SUPPORTED` with a comment noting
  `host_socket_create / host_socket_bind / host_socket_connect /
  host_socket_send / host_socket_recv / host_socket_poll / host_dns_resolve`
  are all TBD.
- `crates/wasi-p3-sockets-cm/src/lib.rs` returns
  `error-code::not-supported` from every op that would need OS state,
  and its module comment explicitly names the missing primitives.
- `wit/README.md`: "`wasi:sockets` and `wasi:http` are out of scope
  for the initial architecture proof."

There is also no `wasi-p3-http` sibling *portable* crate — only the
`-cm` wrapper exists. In the pattern used elsewhere in the repo
(sockets, filesystem, cli), all portable semantics live in a
`wasi-p3-<capability>` rlib and the `-cm` crate wraps it in wit-bindgen
resource / stream / future shapes. HTTP is missing its portable half
by the same rationale: nothing to bounce to.

## The two routes

### Route A — sockets-based cleartext HTTP/1.1

The classic layering: HTTP/1.1 over a raw TCP socket. Guest-side we
already know how to marshal a request line + headers + body chunks
and parse a status line + headers + body. The blocker is the socket
leaves themselves.

**Minimum leaf surface** (naming aligns with the "flat u32 handle"
discipline in `wit/host-primitives.wit`):

```wit
host-socket-tcp-connect: func(
    family: u32,      // 0 ipv4, 1 ipv6
    addr: list<u8>,   // 4 or 16 bytes
    port: u16,
    connect-timeout-ns: u64,
) -> result<u32, host-error>;

host-socket-write: func(fd: u32, bytes: list<u8>) -> result<u32, host-error>;
host-socket-read:  func(fd: u32, max-len: u32)   -> result<list<u8>, host-error>;
host-socket-close: func(fd: u32) -> result<_, host-error>;

host-dns-resolve: func(name: string, family: u32) -> result<list<list<u8>>, host-error>;
```

Guest crate then owns:

- URL parsing (`http://authority/path?query`).
- Header canonicalization and `Host:` injection.
- Chunked transfer encoding (request and response bodies).
- Response-line + header parser (state machine feeding the response
  `stream<u8>` and `future<trailers>` returns via the wit-bindgen
  0.60 pattern from `docs/wit-bindgen-stream-returns.md`).
- `content-length` and `connection: close` framing.
- Timeout enforcement using `clock-monotonic-now-ns`.

**Blocker.** None of `host-socket-*` or `host-dns-*` exist. Adding
them is a real ADR-shaped decision — see §4.

### Route B — an HTTP-shaped host primitive

Push the whole request-response transaction into the host and let the
guest marshal only the framed bytes:

```wit
record host-http-request {
    method: string,
    url: string,
    headers: list<tuple<string, list<u8>>>,
    body: list<u8>,
    timeout-ns: u64,
}
record host-http-response {
    status: u16,
    headers: list<tuple<string, list<u8>>>,
    body: list<u8>,
}
host-http-request-sync: func(req: host-http-request) -> result<host-http-response, host-error>;
```

This mirrors how the browser-wit `fetch-host` interface works and
matches how Endive would want to implement it (Java's
`java.net.http.HttpClient` is one call). It also skirts TLS entirely —
the host owns the socket, so the host owns whichever TLS stack it uses.

**Trade-off.** This *does* pull a WASI-shaped concept (HTTP semantics)
below the primitives boundary, which the ADR-002 discipline
(`wit/host-primitives.wit` module comment; `docs/architecture.md`
"Design principles") explicitly resists. It's the shortest path to a
working `handler.handle` but the least aligned with the sandwich
architecture.

## TLS

Either route has an HTTPS problem.

- **Route A.** TLS in guest Wasm is a 6-12 month project (rustls +
  ring or aws-lc-rs, both non-trivial to build for
  `wasm32-unknown-unknown`; getting entropy right; certificate-store
  bootstrapping). **Punt.** Cleartext HTTP/1.1 is the only sensible
  first landing for Route A.
- **Route B.** TLS lives in the host and is free.

## Recommendation

- **Do not** half-implement Route A. Landing cleartext-only means every
  real-world caller will hit a `TLS-protocol-error` or a bare 400 from
  an https-only server; the ergonomics of "wasi-p3-http exists but
  can't talk to any real https endpoint" are worse than the current
  clean `internal-error("scaffold-only")`.
- **Preferred**: land Route B behind an ADR that acknowledges the
  ADR-002-discipline compromise. The pragmatic argument is that
  browser-wit already has `fetch-host` and Endive already has an
  http-request method — the primitive already exists on the host side,
  it just hasn't been named at the wasip2-host boundary yet.
- **Alternative**: land Route A's socket leaves in isolation because
  wasi-p3-sockets needs them anyway; treat wasi-p3-http as staying
  stubbed until either (a) TLS-in-Wasm becomes tractable or (b) Route
  B lands on top.

## Scope of the change if / when Route B lands

The `-cm` handler body becomes:

1. Read the request's method, path, scheme, authority, headers via the
   guest-side setters that already exist.
2. Pull the request body `stream<u8>` chunk-by-chunk (recipe: `docs/
   wit-bindgen-stream-returns.md` §7 backpressure loop) into a single
   `Vec<u8>`. Reject bodies larger than some cap (16 MiB?) with
   `HTTP-request-body-size(Some(len))`.
3. Build `host-http-request { method, url, headers, body,
   timeout-ns }` and call `host-http-request-sync`.
4. Map `host-error` to `wasi:http/types::error-code` (existing
   `ErrorCode` variant list has every case needed —
   `connection-refused`, `DNS-error`, `HTTP-response-timeout`,
   `TLS-protocol-error`, etc).
5. Build a `Response` resource, spawn a body-writer task that feeds the
   response `stream<u8>` from the host response buffer, resolve the
   trailers future with `Ok(None)`.

**Est LOC in `wasi-p3-http-cm`**: ~120, mostly plumbing.

If a portable `wasi-p3-http` rlib is introduced first (the missing
sibling), Route B's request-marshalling logic moves there; the `-cm`
becomes a pure wit-bindgen shape wrapper the same way `wasi-p2-cli-cm`
wraps `wasi-p2-cli`.

## What lands now

- This document.
- Refresh of the scaffold-only `internal-error` string in
  `crates/wasi-p3-http-cm/src/lib.rs` to point readers at this doc so
  the deferral chain (WIT → scaffold → design doc) is one click.
- No change to `wasi-p3-http-cm`'s WIT surface. Any future
  implementation slots in behind the same exports.

## Not covered here

- **Server-side / incoming**: the WIT `handler` export is bidirectional
  in the spec (host may synthesize incoming requests). The `-cm`
  scaffold treats every `handle` call as an outbound `client.send`
  because there is no separate `client` export in the current world.
  When Route B lands, `handle` and `client.send` share one
  implementation body; separating them out is a WIT-world change
  driven by the eventual `wasi:http/service` world, not by this
  document.
- **HTTP/2, HTTP/3, WebSockets, server-sent events.** All out of scope
  until Route A or Route B is real.
