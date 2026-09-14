# demos/reverse-proxy — a proxy expressed as three capability grants

Two wasi:http/proxy components, running under two `wasmos http serve`
listeners:

- **Origin** — `wasmos-app-axum` on `127.0.0.1:9200`. Handles the
  actual requests (`/hello`, `/echo`, `/counter`, etc.).
- **Reverse proxy** — `wasmos-app-proxy` on `127.0.0.1:9201`.
  Reads its upstream URL and optional strip-prefix from guest env
  vars, then forwards every request to the origin via the host's
  `wasi:http/outgoing-handler` binding.

## Run recipe

```sh
cargo build --release -p wasmos-app-axum   --target wasm32-wasip2
cargo build --release -p wasmos-app-proxy  --target wasm32-wasip2
cargo build --release -p wasmos-cli

# Terminal 1 — origin
./target/release/wasmos http serve \
    target/wasm32-wasip2/release/wasmos-app-axum.wasm \
    --listen 127.0.0.1:9200

# Terminal 2 — reverse proxy
./target/release/wasmos http serve \
    target/wasm32-wasip2/release/wasmos-app-proxy.wasm \
    --listen 127.0.0.1:9201 \
    --env WASMOS_PROXY_UPSTREAM=http://127.0.0.1:9200 \
    --allow-outbound 127.0.0.1:9200

# Terminal 3 — talk to the proxy
curl -sf http://127.0.0.1:9201/hello              # → same as :9200/hello
curl -sf -X POST -d ping http://127.0.0.1:9201/echo
```

Or run `./demos/reverse-proxy/smoke.sh` to build both wasm artifacts,
launch both listeners, and assert the forwarding, strip-prefix, and
allow-list-denial paths end-to-end.

## What capabilities were granted

Three flags, all on the proxy listener:

1. `--env WASMOS_PROXY_UPSTREAM=http://127.0.0.1:9200` — the upstream
   base URL. Required; missing / empty returns 503 on every request.
2. `--env WASMOS_PROXY_STRIP_PREFIX=/api` — optional. If set, the
   proxy strips the prefix from the incoming path before forwarding
   (`/api/users` → upstream `/users`). Missing prefix on incoming
   returns 404.
3. `--allow-outbound 127.0.0.1:9200` — restricts the proxy's outbound
   authority. Anything not on the list is failed at the host hook
   (`MinimalHooks::send_request` returns `HttpRequestDenied`, surfaced
   to the guest as a `wasi:http/types.error-code`) and rendered as a
   502 to the client.

The proxy component owns no network access on its own. The
`--allow-outbound` flag is the entire enforceable boundary — omit it
and the host emits a WARN at startup and any outbound is allowed,
which is the intentional dev-friendly default.

## The framing

The "application" here is expressed as three capability grants (`--env`
upstream URL, `--env` prefix, `--allow-outbound`), not as code. The
same `wasmos-app-proxy.wasm` becomes a completely different service
depending on which upstream you point it at and which authorities you
allow — no rebuild, no config file baked in.
