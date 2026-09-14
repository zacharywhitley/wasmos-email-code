# Docker Compose example — `wasm-continuity` envelope receiver

Wraps `wasm-continuity-example-service-runner` in a multi-stage
container and brings it up under docker compose. Intended as the
shortest path from `git clone` to a running continuity endpoint.

## Prerequisites

- Docker 24+ (for the buildkit-style cache mounts the Dockerfile uses)
- `docker compose` v2

## Bring it up

From the workspace root (the compose file's build context is `../..`
so `docker compose` needs to see the whole workspace):

    docker compose -f examples/deploy-compose/docker-compose.yml up --build

First build is slow — a full workspace `cargo build --release` compiles
every dependency. The cache mounts (`--mount=type=cache,...` in the
Dockerfile) make repeat builds much faster.

When the container is up you should see:

    wasm-continuity  | wasm-continuity-service-runner ready
    wasm-continuity  |   handoff : http://0.0.0.0:8080/handoff
    wasm-continuity  |   admin   : http://0.0.0.0:9090/healthz
    wasm-continuity  |             http://0.0.0.0:9090/metrics
    wasm-continuity  |   envelopes: /var/lib/wasm-continuity/envelopes
    wasm-continuity  |   audit    : /var/log/wasm-continuity/audit.jsonl

## Poke it

The admin surface is script-friendly:

    curl -sS http://127.0.0.1:9090/healthz
    # -> {"status":"ok"}

    curl -sS http://127.0.0.1:9090/metrics
    # -> Prometheus text-format exposition, e.g.
    #    wasm_continuity_envelopes_persisted_total{workload_id="…"} 3
    #    wasm_continuity_envelope_bytes_bucket{le="1024"} 3
    #    wasm_continuity_handoffs_rejected_total{reason="other"} 0
    #    process_uptime_seconds 42.7

The `/handoff` endpoint expects a sealed `ContinuityEnvelope`. A
malformed body returns a `400` with a JSON `Rejected` ack — useful as
a smoke test:

    curl -sS -X POST http://127.0.0.1:8080/handoff \
      -H 'content-type: application/json' \
      -d '{"envelope":null}'

Expected:

    {"ack":"rejected","reason":"bad request body: invalid type: null, ..."}

For a real handoff, use the `HttpClient` in
`wasm-continuity-transport-http` (the crate's `tests/http_roundtrip.rs`
shows the full shape) — the transport is not meant to be hand-authored
from `curl`.

## Poke the audit log and envelopes

    docker compose exec wasm-continuity \
      tail -f /var/log/wasm-continuity/audit.jsonl
    docker compose exec wasm-continuity \
      ls /var/lib/wasm-continuity/envelopes

Each successful handoff writes one envelope named
`<workload-id>.envelope` atomically (temp-file + rename).

## Tear it down

    docker compose -f examples/deploy-compose/docker-compose.yml down

Add `-v` to also drop the `envelopes` and `audit` volumes.

## What this does NOT include

- No TLS. Terminate at a reverse proxy in front of the container.
  `WCS_TLS_CERT_PATH` / `WCS_TLS_KEY_PATH` are reserved but not
  wired up yet — see `docs/deployment.md`.
- No auth. The endpoint accepts any client that can reach `:8080`.
- No horizontal scaling. The service is single-threaded and rebinds
  the handoff port between handoffs.
