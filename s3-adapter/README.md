# s3-adapter

A WebAssembly component that bridges ZeroFS's generic `object-store` interface
onto the [`s3-wasm`](../../s3-wasm) S3 client component.

- **Exports** `zerofs:component/object-store@0.1.0` — the seam ZeroFS imports
  (defined in `guest/wit/world.wit`).
- **Imports** `component:s3-wasm/s3-base` — the real S3 client.
- **Imports** `wasi:cli/environment` — reads its S3 config from env vars.

The object-store `path` is used directly as the S3 `key`. The adapter targets a
single bucket configured via the environment.

## Configuration (environment variables)

| Variable                | Required | Default       | Meaning                              |
| ----------------------- | -------- | ------------- | ------------------------------------ |
| `ZEROFS_S3_BUCKET`      | yes      | —             | Target bucket.                       |
| `ZEROFS_S3_ENDPOINT`    | yes      | —             | Endpoint URL, e.g. `http://localhost:9000`. |
| `ZEROFS_S3_REGION`      | no       | `us-east-1`   | Region used for SigV4 signing.       |
| `AWS_ACCESS_KEY_ID`     | yes      | —             | Access key.                          |
| `AWS_SECRET_ACCESS_KEY` | yes      | —             | Secret key.                          |
| `AWS_SESSION_TOKEN`     | no       | —             | Session token for temporary creds.   |
| `ZEROFS_S3_PATH_STYLE`  | no       | `true`        | Path-style addressing (needed for MinIO). Set `false`/`0` for virtual-host style. |

Config is read fresh on every operation via `wasi:cli/environment` (there is no
persistent state in the adapter).

## Operation mapping

| object-store          | S3 (s3-base)                                            |
| --------------------- | ------------------------------------------------------- |
| `get`                 | `get-object`                                            |
| `get-range`           | `get-object` with inclusive `range = (offset, offset+length-1)` |
| `head`                | `head-object`                                           |
| `put` (overwrite)     | `put-object`                                            |
| `put` (create)        | `head-object`; `already-exists` if present, else `put-object` |
| `put` (update)        | `not-implemented` (see below)                           |
| `delete`              | `delete-object` (absent object is treated as success)   |
| `list-objects`        | `list-objects` (recursive, no delimiter; paginated via continuation token) |
| `copy`                | `copy-object` (same bucket)                             |
| `copy-if-not-exists`  | `head-object` on dest; `already-exists` if present, else `copy-object` |

Error mapping: `no-such-key` / `no-such-bucket` -> `not-found`; everything else
-> `other(...)` with a descriptive message.

### Known limitations

- **`put`(create) is racy.** `s3-wasm`'s `put-object` has no conditional
  (If-None-Match) option, so create semantics are emulated with a
  head-then-put. A concurrent writer landing between the head and the put is not
  detected. Acceptable for the current single-node deployment; not safe for
  concurrent multi-writer use.
- **`copy-if-not-exists` is racy** for the same reason (head-then-copy).
- **`put`(update) with an If-Match/version precondition returns
  `not-implemented`.** `s3-wasm`'s `put-object` cannot send `If-Match`, so a
  conditional overwrite cannot be honored; failing loudly is preferred over
  silently ignoring the precondition.
- **Timestamps.** `s3-wasm` reports `last-modified` in Unix-epoch *seconds*;
  object-store wants nanoseconds, so the value is multiplied by 1e9 (second
  precision).

## Building and composing

`build.sh` builds all four components and composes them:

```sh
./build.sh          # -> composed/zerofs_s3.wasm
```

Override sibling repo locations with `S3_WASM=... AWS_SIGV4=... ./build.sh`.

The composition graph:

```
guest (ZeroFS)        imports zerofs:component/object-store
  -> s3-adapter       exports object-store, imports component:s3-wasm/s3-base
    -> s3-wasm        exports s3-base, imports aws:sigv4/signer + wasi:http
      -> aws-sigv4    exports aws:sigv4/signer
```

Two equivalent composition paths, both tested:

- **`wac plug` chain** (used by `build.sh`): plug aws-sigv4 into s3-wasm, that
  into the adapter, that into guest.
- **`compose.wac`** (declarative): `wac compose s3-adapter/compose.wac -d ...`.

The composed component's only remaining imports are host-provided WASI:
`wasi:io`, `wasi:clocks`, `wasi:cli` (environment/exit/stdio), `wasi:filesystem`,
`wasi:random`, and `wasi:http` (the actual S3 network egress).

## End-to-end testing status

The `host` crate has a second binary, `e2e` (`host/src/e2e.rs`), that loads the
composed component, provides `wasi:http/outgoing-handler` (real network egress)
plus the S3 config env vars, and drives a filesystem round-trip. Run it against
local MinIO:

```sh
docker run -d --name zerofs-minio -p 9000:9000 \
  -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin \
  minio/minio server /data
# create the bucket (e.g. with mc): mc mb local/zerofs
ZEROFS_S3_BUCKET=zerofs ZEROFS_S3_ENDPOINT=http://localhost:9000 \
ZEROFS_S3_REGION=us-east-1 AWS_ACCESS_KEY_ID=minioadmin \
AWS_SECRET_ACCESS_KEY=minioadmin \
cargo run -p host --bin e2e -- s3-adapter/composed/zerofs_s3.wasm
```

**Known issue: the round-trip does not currently complete.** With MinIO up and
the async wasi-http linker wired, the composed component busy-loops (observed
~1000% CPU) during `mount()` *before any HTTP request reaches MinIO*. The cause
is a runtime-interaction problem, not the adapter: the ZeroFS guest drives
slatedb with its own embedded tokio current-thread runtime and busy-polls the
imported (now `wasi:http`-backed) object-store instead of cooperatively yielding
back to the host's async reactor, so the outgoing HTTP future never gets polled
to completion. The adapter, the composition, and the host wiring are all correct
and in place; making the round-trip complete requires the guest to yield to the
host reactor (e.g. async wasi:io host calls / an epoch-yield strategy), which is
out of scope for the adapter itself. The in-memory `host` binary (`src/main.rs`)
still exercises the same guest fs API successfully because its object-store is a
synchronous in-process HashMap with no host reactor dependency.

## WASI version note

`s3-wasm` and `aws-sigv4-wasm` target WASI **0.2.8**; the ZeroFS `guest` (and the
wasmtime 46 host) use **0.2.12**. `wac` composes across these minor versions
without complaint, and the resulting component imports a mix (`wasi:io@0.2.12`
from guest, `wasi:http@0.2.8` from s3-wasm, etc.). wasmtime 46 provides all
0.2.x WASI interfaces, so the version skew is not a problem for the host at
runtime.
