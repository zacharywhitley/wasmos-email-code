# wasm-continuity — Deno deploy demo

Track-B / B5 second framework integration per `docs/design-adoption-strategy.md`, after the
Cloudflare Workers demo in `../deploy-cloudflare-workers/`. Runs the form-recovery workload
component under the wasm-cm runtime-guest inside a long-running `Deno.serve` process, with
`ContinuityEnvelope`s persisted per-session so state survives process restarts.

## Shape choice: A (Deno consumes the browser scaffold verbatim)

Every primitive the wit-js-bindgen browser scaffold reaches for — `fetch`, `WebAssembly.compile`,
`TextEncoder`/`TextDecoder`, `crypto.getRandomValues`, `performance.now`, `DataView`, `BigInt` — is
a Web-standard global that Deno provides by default. And Deno has no dynamic-Wasm-compile ban like
the one that forced the Workers lane to pre-decompose its components. So the demo consumes
`@tegmentum/wasmos-browser` unchanged; no `wasmos-deno` sibling package is needed.

The scaffold's local path is wired up via `deno.json`'s imports map (the npm package isn't published
yet). When it is, `deno.json` flips one line to `"npm:@tegmentum/wasmos-browser"` and this demo is
portable to any Deno host without the sibling repo.

## Status

Fully working end-to-end. Boot, component parse, instance setup, `callExport`, snapshot, hydrate,
per-session envelope persistence, restart-survives, structured logging, request-id correlation, and
input validation all pass. `deno task test` runs 10 tests green in ~50 ms.

(Note: an earlier revision of this README described a "Wall 11" upstream gap in `wasm-cm` that
blocked every `callExport`. That has since been closed in the runtime-guest wasm shipped from
`~/git/wit-js-bindgen/examples/wasmos-browser/runtime-guest/`.)

## Layout

```
examples/deploy-deno/
├── README.md              (this file)
├── deno.json              (imports map, tasks)
├── deployctl.json         (Deno Deploy config)
├── main.ts                (Deno.serve HTTP handler + storage backends)
├── form-driver.ts         (WasmCM value-frame codec + form calls;
│                           copied verbatim from
│                           deploy-cloudflare-workers/src/form-driver.ts)
├── logger.ts              (@std/log JSON-formatter setup, per-request logger)
├── test.ts                (deno test — 10 unit + integration cases)
└── data/                  (created at runtime; holds envelopes/${sessionId}.bin
                           when STORAGE=file)
```

No `package.json`, no `node_modules`, no `wrangler.jsonc`. Deno handles TypeScript and modules
natively — the only ceremony is the imports map in `deno.json`.

The two `.wasm` binaries are read at runtime from the sibling wit-js-bindgen repo:

- `../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`
- `../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/form-recovery.wasm`

Both paths are overridable via `RUNTIME_GUEST_WASM` / `FORM_RECOVERY_WASM` env vars — required for
Deno Deploy since the sibling repo doesn't exist there (see the Deno Deploy section below).

## Endpoints

Every state route takes a `:sessionId` path segment. Session ids must match `[A-Za-z0-9_-]{1,64}` —
the router rejects anything else with `HTTP 400` so a malicious client can't traverse (`../`) or
smuggle path separators into the filesystem / KV keyspace.

- `GET  /` — landing page.
- `GET  /health` — `{ ok, storage, sessions[] }`. `sessions` lists every session id that has an
  envelope in the current storage backend.
- `GET  /form/:sessionId` — hydrate this session's envelope from storage, return the form state as
  JSON. `hydrated: false` when the envelope didn't exist.
- `POST /form/:sessionId` — patch subset of `{ title, body, priority, cursor }`, snapshot, persist
  envelope keyed on `sessionId`, return the new state.
- `POST /form/:sessionId/save` — clear the dirty flag (mark this session's form saved).
- `POST /form/:sessionId/reset` — delete this session's persisted envelope.

Every response includes an `x-request-id` header for cross-log correlation.

**Breaking change from Task #98's demo:** the single-envelope `/form` route is gone. Every handler
is per-session. Migrate old smoke scripts by rewriting `/form` to `/form/default` (or any other id).

## Storage backends

Selected via the `STORAGE` env var:

| `STORAGE`        | Backend          | Keys                       | Notes                                                                            |
| ---------------- | ---------------- | -------------------------- | -------------------------------------------------------------------------------- |
| `file` (default) | Local filesystem | `data/envelopes/${id}.bin` | No unstable flags. Works on stock Deno 2.x. Recommended for local dev.           |
| `kv`             | `Deno.openKv()`  | `["envelope", ${id}]`      | Requires `--unstable-kv` on stable Deno 2.9.4. Managed on Deno Deploy (no flag). |

On the Deno version this demo was authored against (2.9.4), `Deno.openKv` still requires
`--unstable-kv`:

```sh
$ deno eval 'await Deno.openKv(":memory:")'
error: Deno.openKv is not a function

$ deno eval --unstable-kv 'await Deno.openKv(":memory:")'   # works
```

That's the reason the demo defaults to `file` — one fewer flag on the run command. Deno Deploy
exposes `Deno.openKv` as managed infrastructure without the flag, so on Deploy you flip `STORAGE=kv`
and get durable persistence for free (see `deployctl.json`).

## Authentication

Bearer-token auth guards every `/form/:sessionId` route (and its `/save` + `/reset` sub-actions).
Configure via one of two env vars — hash form is preferred so plaintext never sits in env.

| Env var                | Format                       | Notes                                                            |
|------------------------|------------------------------|------------------------------------------------------------------|
| `WCS_AUTH_TOKEN_HASH`  | 64-char SHA-256 hex          | Preferred. `echo -n 'my-secret' \| shasum -a 256 \| cut -d' ' -f1` |
| `WCS_AUTH_TOKEN`       | Plaintext                    | Convenience for local dev. Hash takes precedence when both set.  |

When neither is set the endpoints run **unauthenticated** and boot logs `WARN auth: DISABLED`.
That's the local-dev default; anyone reaching for this demo on a public network should set at
least one of the two env vars.

Requests supply the token as `Authorization: Bearer <token>`:

```sh
export WCS_AUTH_TOKEN='dev-secret'
deno task dev &

# Rejected — no header.
curl -X POST http://localhost:8000/form/alpha -d '{"title":"hi"}'
# → 401 {"error":"unauthorized"}

# Accepted.
curl -X POST http://localhost:8000/form/alpha \
  -H 'Authorization: Bearer dev-secret' \
  -H 'content-type: application/json' \
  -d '{"title":"hi"}'
# → 200
```

`/` (landing) and `/health` stay unauthenticated in every mode so ops probes don't need the secret.

**Comparison is constant-time** — the digest fold in `ctEqual` doesn't short-circuit on a byte
mismatch, so a probing client can't measure timing differences to learn the token prefix.

**Not covered here**: per-user scoping (any valid bearer can read/write any session), rate
limiting, token rotation, JWT/OIDC. Real deployments should layer their own identity story on
top; the substrate story is orthogonal.

## Run

```sh
cd examples/deploy-deno
deno task dev
# equivalent to:
#   deno run --allow-net --allow-read --allow-write --allow-env main.ts
```

Permissions explained:

- `--allow-net` — bind port 8000 for `Deno.serve`.
- `--allow-read` — read the two `.wasm` files + envelope files.
- `--allow-write` — create `data/envelopes/`, write per-session envelope files, delete on reset.
- `--allow-env` — read `RUNTIME_GUEST_WASM`, `FORM_RECOVERY_WASM`, `DATA_DIR`, `PORT`, `STORAGE`,
  `LOG_LEVEL`.

Env vars:

| Var                  | Default                     | Purpose                                          |
| -------------------- | --------------------------- | ------------------------------------------------ |
| `PORT`               | `8000`                      | HTTP port                                        |
| `RUNTIME_GUEST_WASM` | sibling wit-js-bindgen path | runtime-guest .wasm blob                         |
| `FORM_RECOVERY_WASM` | sibling wit-js-bindgen path | workload .wasm blob                              |
| `DATA_DIR`           | `./data`                    | root of the file-backed envelope tree            |
| `STORAGE`            | `file`                      | `file` or `kv`                                   |
| `LOG_LEVEL`          | `INFO`                      | `DEBUG` / `INFO` / `WARN` / `ERROR` / `CRITICAL` |

## Tests

```sh
deno task test
```

Runs `test.ts` against the real wasm blobs (no mocking). Covers:

1. **Boot** — `bootRuntimeGuest` + `parseComponent` + `instantiateWithImports` all return usable
   handles.
2. **Round-trip** — patch a fresh instance, snapshot, spin up a _second_ instance, hydrate, and
   assert `readAll()` matches on both sides.
3. **Restart-survives** — write the envelope through one `FileEnvelopeStore` instance, throw it
   away, re-open a new `FileEnvelopeStore` pointing at the same directory, hydrate → state
   preserved. Also verifies `list()` and `delete()`.
4. **Validation** — bad JSON body → 400, bogus priority → 400, path-traversal session id → 400.
5. **Route parsing** — `matchFormRoute` + `isValidSessionId` unit tests.
6. **Hydrate rejection** — a garbage envelope raises a descriptive `Error`.

Expected output:

```
ok | 10 passed | 0 failed
```

## Structured logging + observability

Every log line is a single JSON object on stderr:

```json
{
  "time": "2026-07-31T19:13:25.289Z",
  "level": "INFO",
  "msg": "envelope persisted",
  "requestId": "2506c724-16a3-4f76-9f15-37f23eb35710",
  "sessionId": "session-alpha",
  "envelopeSizeBytes": 509,
  "storage": "file"
}
```

`requestId` is auto-injected on every log line inside an HTTP handler (via `forRequest(id)` in
`logger.ts`) so you can `jq 'select(.requestId == "…")'` to reconstruct a per-request timeline. The
router also mirrors the id back on the `x-request-id` response header.

### OpenTelemetry

Deno 2.x has built-in OpenTelemetry that auto-scrapes `console.error` (which `@std/log`'s
`ConsoleHandler` writes to) into `LogRecord`s. To ship these lines to an OTel collector without any
code changes, start the process with:

```sh
OTEL_DENO=true \
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 \
OTEL_SERVICE_NAME=wasm-continuity-deno \
deno task dev
```

See <https://docs.deno.com/runtime/fundamentals/open_telemetry/> for the current environment matrix
(traces, metrics, logs, sampling, and endpoint protocol).

Because the log formatter emits pre-structured JSON, downstream OTel processors can promote the JSON
fields (`sessionId`, `envelopeSizeBytes`, etc.) into `LogRecord` attributes without regexing prose.

## Deno Deploy

Config lives in `deployctl.json`:

```json
{
  "project": "wasm-continuity-deno-demo",
  "entrypoint": "main.ts",
  "include": ["main.ts", "form-driver.ts", "logger.ts", "deno.json", "wasm/**"],
  "exclude": ["data/**", ".git/**", "node_modules/**"],
  "env": {
    "STORAGE": "kv",
    "RUNTIME_GUEST_WASM": "./wasm/wasmcm_runtime_guest.wasm",
    "FORM_RECOVERY_WASM": "./wasm/form-recovery.wasm",
    "LOG_LEVEL": "INFO"
  }
}
```

**Prep step before `deployctl deploy`:** copy the two wasm blobs from the sibling wit-js-bindgen
repo into `./wasm/`, since Deploy can't reach paths outside the project root:

```sh
mkdir -p wasm
cp ../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm wasm/
cp ../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/form-recovery.wasm         wasm/
deployctl deploy
```

The env vars in the config point the runtime-guest loader at those bundled assets and flip storage
to Deno KV (which is managed on Deploy — no `--unstable-kv` needed on the server side).

Not attempted from this session (needs a Deno Deploy account). The config was authored against the
`deployctl` schema at
<https://raw.githubusercontent.com/denoland/deployctl/main/action/schema.json>. If Deploy has
migrated to `deno deploy` native config in `deno.json` since, translate the `include`/`env` fields
verbatim.

## Manual verification (Task #98 sanity + new features)

```sh
# Clean slate.
deno task reset

# Boot with debug logging.
LOG_LEVEL=DEBUG deno task dev &
sleep 2

# Sanity — no sessions yet.
curl http://localhost:8000/health
# → { "ok": true, "storage": "file", "sessions": [] }

# Per-session writes.
curl -X POST http://localhost:8000/form/alpha \
  -H 'content-type: application/json' -d '{"title":"A","body":"alpha"}'
curl -X POST http://localhost:8000/form/beta \
  -H 'content-type: application/json' -d '{"title":"B","body":"beta"}'

# Per-session reads — isolated.
curl http://localhost:8000/form/alpha   # → title=A
curl http://localhost:8000/form/beta    # → title=B

# Restart-survives.
pkill -f "deno.*main.ts"
deno task dev &
sleep 2
curl http://localhost:8000/form/alpha   # → same title=A
curl http://localhost:8000/form/beta    # → same title=B

# Session-id validation.
curl -i http://localhost:8000/form/../etc         # → 400
curl -i http://localhost:8000/form/'has space'    # → 400

# Reset one session leaves the other alone.
curl -X POST http://localhost:8000/form/alpha/reset
curl http://localhost:8000/health
# → sessions: ["beta"]

pkill -f "deno.*main.ts"
```

## Follow-up scope

Substrate (upstream in wit-js-bindgen):

- Publish `@tegmentum/wasmos-browser` on npm and flip the imports map from local path to `npm:`
  specifier — the demo becomes portable without the sibling wit-js-bindgen checkout.

Local (this demo) — production hardening:

- **Auth / authz.** Any client who guesses a session id can read and write it. A real deploy needs a
  session-token check (e.g. a signed cookie or a bearer token) on every `/form/:sessionId` route,
  plus rate limiting to make guessing infeasible. Deferred: intentionally out of scope for a
  substrate demo, but must land before a real user's data goes through it.
- **WebSocket / SSE fan-out** so multiple browser tabs open on the same session id see live updates.
  `Deno.serve` supports the `Upgrade` header natively.
- **Cross-runtime session portability.** Nothing today prevents the same envelope written by the
  browser demo's `localStorage` from being POSTed here and hydrated — but that pathway isn't tested.
  A cross-runtime conformance suite would live alongside this demo.
- **Multi-tenant hardening.** File backend leaks total session count via readdir; a real
  multi-tenant deploy wants per-tenant subdirectories or KV prefixes.
- **Envelope size guard.** No upper bound today. A malicious client can send a huge patch and drive
  the envelope arbitrarily large. Cap `env.byteLength` on write.
- **Atomic file write.** `writeEnvelope` should temp-file-then-rename for crash safety on the file
  backend.
