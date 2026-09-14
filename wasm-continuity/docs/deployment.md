# Deployment story

Track B / B4 of `docs/design-adoption-strategy.md`: real ops guidance
for running a continuity-capable service. The pieces already exist; this
document is the shortest path from `cargo build` to a running endpoint.

## What you're deploying

A long-running HTTP endpoint that accepts sealed
`wasm-continuity::ContinuityEnvelope` payloads, verifies their integrity
digest, and persists each envelope atomically to disk. Underneath it is
a plain composition of substrate pieces:
`wasm-continuity-transport-http` (wire), `EnvelopeSink` from
`wasm-continuity-example-durable-continuation` (durable inbox), and
`JsonlAuditSink` from `wasm-continuity-driver` (lifecycle audit trail).
Real workloads bolt a `Substrate` + `ProfileRegistry` + `PlacementPolicy`
onto the same shape.

## Minimum viable service

`crates/wasm-continuity-example-service-runner` is the smallest binary
that composes those crates into something you can `docker compose up`.
Configuration is entirely environment-driven:

    WCS_BIND_ADDR        default 0.0.0.0:8080  socket for /handoff
    WCS_ADMIN_BIND_ADDR  default 0.0.0.0:9090  socket for /healthz + /metrics
    WCS_ENVELOPE_DIR     default ./envelopes   where sealed envelopes land
    WCS_AUDIT_PATH       default ./audit.jsonl JSONL lifecycle log
    WCS_TLS_CERT_PATH    unset                 PEM cert chain — enables TLS when set with KEY_PATH
    WCS_TLS_KEY_PATH     unset                 PEM private key — enables TLS when set with CERT_PATH

Build and run:

    cargo run -p wasm-continuity-example-service-runner
    # or, containerised:
    docker compose -f examples/deploy-compose/docker-compose.yml up

The binary loops on `HttpServer::serve_one` — the underlying transport
is single-shot per bind (see the crate-level notes on
`wasm-continuity-transport-http`) and the loop handles one envelope at
a time. That is fine for demonstrations and single-tenant use; a
production event ingestor would replace this with a persistent
`hyper::Server` accepting parallel handoffs.

## HTTP transport wiring

The handoff socket (`WCS_BIND_ADDR`) exposes exactly one route:
`POST /handoff` with a JSON body `{ "envelope": <ContinuityEnvelope> }`
and a JSON ack `{ "ack": "activated", "activated_generation": <u64> }`
or `{ "ack": "rejected", "reason": <string> }`. Non-`/handoff` paths
return 404; non-`POST` verbs on `/handoff` return 405; bodies larger
than `DEFAULT_MAX_BODY_BYTES` (16 MiB) return 413.

## Operational endpoints

The admin socket (`WCS_ADMIN_BIND_ADDR`, default `0.0.0.0:9090`) runs
on a separate port from `/handoff` — the transport crate is single-shot
per bind and does not multiplex additional routes, so the runner
serves the operator-facing endpoints from its own tiny HTTP/1.1
server. Anything other than `GET` on these paths returns 405; unknown
paths return 404. There is no request body; request bodies are drained
and discarded.

    GET /healthz    200 OK  application/json  {"status":"ok"}
    GET /metrics    200 OK  Prometheus text exposition (v0.0.4)

Metrics families exposed by `/metrics`:

- `wasm_continuity_envelopes_persisted_total{workload_id="…"}` —
  counter, incremented after each successful `EnvelopeSink::write`.
- `wasm_continuity_envelope_bytes` — histogram of sealed envelope
  sizes in bytes (buckets: 256 through 16 MiB in powers of two,
  plus `+Inf`).
- `wasm_continuity_handoffs_rejected_total{reason="…"}` — counter
  with `reason="integrity_mismatch"` (server-side integrity check
  failed before the handler ran) and `reason="other"` (handler-
  returned `Rejected`, transport wire error, or handler panic).
- `process_uptime_seconds` — gauge, seconds since the process
  started.

Use `curl http://127.0.0.1:9090/healthz` for Kubernetes liveness/
readiness probes and Docker healthchecks; point a Prometheus scrape
job at `http://127.0.0.1:9090/metrics`.

## TLS

Native TLS on `/handoff` is supported via `tokio-rustls`. Set both
env vars to enable:

    WCS_TLS_CERT_PATH   /path/to/fullchain.pem  # PEM cert chain, leaf first
    WCS_TLS_KEY_PATH    /path/to/private.key    # PEM PKCS#8, PKCS#1, or SEC1

Setting exactly one of the two is a boot-time error — the runner
refuses to start plaintext when a partial TLS config is present, on
the theory that "I asked for TLS and got HTTP" is the worst failure
mode. The scheme reported in the startup banner reflects the
resolved mode (`http://` when both unset, `https://` when both set).

Local test: `openssl req -x509 -newkey rsa:2048 -keyout k.pem -out
c.pem -days 30 -nodes -subj "/CN=localhost" -addext
"subjectAltName=DNS:localhost,IP:127.0.0.1"` generates a
self-signed pair. Then
`WCS_TLS_CERT_PATH=c.pem WCS_TLS_KEY_PATH=k.pem
wasm-continuity-service-runner`. Client-side (curl):
`curl --cacert c.pem -X POST https://localhost:8080/handoff ...`.

**Admin surface (`/healthz`, `/metrics`) remains plaintext today.**
It runs on a hand-rolled std-only HTTP server that hasn't been
wrapped with rustls. Two mitigations for real deployments: bind the
admin socket to loopback only (default `WCS_ADMIN_BIND_ADDR=127.0.0.1:9090`
is already loopback-friendly), or front it with the same reverse
proxy that terminates TLS on the public `/handoff` endpoint. Adding
rustls to the admin server is tracked as a follow-up.

For a reverse-proxy-only setup (no native TLS on the runner), keep
both env vars unset; nginx / Envoy / Caddy / Cloudflare in front of
the runner is a fine plaintext-to-TLS story. Set `X-Forwarded-For`
headers at the proxy if downstream audit needs the real client IP.

## Audit sink integration

`JsonlAuditSink` writes one JSON object per line to the file at
`WCS_AUDIT_PATH`, flushing after every event. Each line is a
`ContinuityEvent` — the `kind` tag is kebab-case and every event carries
the workload id:

    {"kind":"snapshot-generated","workload_id":"019fb4f6-...","source_generation":7,"envelope_bytes":522}

Tail-and-forward is the intended integration path. A Fluent Bit
`[INPUT] Name tail Path /var/log/wasm-continuity/audit.jsonl Parser
json` or a Vector `sources.wasm_continuity.type = "file"` will pick up
new lines with no further ceremony. For humans:
`tail -f audit.jsonl | jq '.'`.

## Placement policy hooks

`wasm-continuity-placement` defines a synchronous `PlacementPolicy`
trait; reference impls are `LocalPolicy` (always stay), `EagerPolicy`
(always route to one destination), and `FeatureFilterPolicy` (first
candidate whose `features` cover every capability requirement). A
static-config placement policy loading its candidate list from a JSON
file or env var is a one-page wrapper. Real service-discovery
integration — Consul, etcd, a Girder registry — populates the
`candidates: Vec<Destination>` list per consultation; the trait shape
does not change.

## Cost model

Numbers from `wasm-continuity-instrument/benches/yield_overhead.rs` and
the envelope shape observed in the sample runner:

- **Preemption yields.** Function-entry yields cost roughly 3-4 ns each
  and back-edge yields around 0.5-2 ns. Impact on real workloads
  depends entirely on call density. The `call_sparse` scenario (~one
  helper call per 1000 iterations) lands at roughly +0.5 % over
  baseline — inside the noise floor. `call_dense` (a helper call every
  iteration) is a worst case around +400 % because the yield fires as
  often as the loop body itself. Most application code sits close to
  the sparse end.
- **Envelope size.** A trivial counter-shaped workload seals to about
  522 B on disk; production envelopes we have measured land in the
  500-1000 B range once `resource_state` and `effect_state` are
  populated. Envelope write cost is dominated by the `fsync` after the
  temp-file write (~1-10 ms on a warm SSD, milliseconds under load).
- **Handoff latency.** One accept + JSON deserialize + integrity
  digest + fsync + JSON serialize round-trips in low single-digit
  milliseconds on loopback.

## What this does NOT cover

- No multi-tenant hardening: no per-workload isolation, no rate
  limiting, no auth.
- No observability dashboards, no distributed traces (metrics are
  exposed at `/metrics` but dashboarding is on you).
- No native TLS on the admin surface (`/healthz`, `/metrics`) — bind
  it to loopback or front with a proxy. Handoff endpoint has native
  TLS. See the "TLS" section above.
- No CI/CD glue, no secrets management guidance.
- No Kubernetes manifests (the compose file translates directly if
  you need one).
- No real service-discovery adapter — placement policy interface only.
