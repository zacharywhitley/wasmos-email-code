# wasmos-audit wasm32-wasip2 end-to-end integration harness

**Status:** VERIFIED end-to-end on 2026-08-03 in commit on branch
`s7/audit-e2e-wasm-run`. The wasm-guest, native host driver, and
composition/runner story are in place; the smoke test runs green
against a real `wac compose`-produced fixture and asserts on the
sealed record contents. On a clean checkout without
`~/git/secure-log/dist/secure-log-file.wasm` the smoke prints a
`skipping smoke_wasm_audit_roundtrip: <recipe>` diagnostic and
returns cleanly rather than failing CI. See
[`tests/e2e-audit-wasm/README.md`](../../tests/e2e-audit-wasm/README.md)
for the operator-facing run recipe.

Companion doc to [`chronos-wasm32-e2e-harness.md`](./chronos-wasm32-e2e-harness.md).
That doc explains how to exercise Chronos's WIT-imported SQLite
substrate from a real wasm-guest against a real SQLite runtime
component. This doc explains how to exercise the wasmos-audit
provider + a real secure-log runtime component from a real
wasm-guest that emits `wasmos:audit/audit@0.1.0` events.

## What the harness is

A four-artifact composition:

```
                        ┌─────────────────────────────────────────────┐
                        │  smoke wasm-guest                           │
                        │  ─ imports wasmos:audit/audit@0.1.0         │
                        │  ─ imports secure-log:log/log@0.1.0         │
                        │             (only used to open() the store) │
                        │  ─ exports smoke.run() -> result            │
                        │  ─ built from tests/e2e-audit-wasm/guest/   │
                        └───────────────┬─────────────────────────────┘
                                        │  wac plug
                                        ▼
                        ┌─────────────────────────────────────────────┐
                        │  composed component                         │
                        │  ─ imports wasi:* + wasmos:host/*           │
                        │  ─ exports smoke.run() -> result            │
                        └───────────────┬─────────────────────────────┘
                                        │  wasmtime host + wasi:p2 +
                                        │  wasmos_runtime::host_invocation
                                        ▼
                        ┌─────────────────────────────────────────────┐
                        │  native #[test] in tests/e2e-audit-wasm/    │
                        │  host/ drives smoke.run(); asserts on Ok    │
                        │  + reads back the sealed JSONL file to      │
                        │  verify `wasmos-audit-cbor-v1` records      │
                        └─────────────────────────────────────────────┘

  smoke wasm-guest  ◀─plug─  wasmos_audit_provider.component.wasm
                             (crates/wasmos-audit-provider, wasm32-wasip2
                              cdylib; imports secure-log:log/{log,encoder},
                              wasmos:host/*, wasi:random; exports
                              wasmos:audit/audit)

  audit-provider    ◀─plug─  secure-log-file.wasm
                             (~/git/secure-log/dist/secure-log-file.wasm;
                              composed core+store-file+keystore; exports
                              secure-log:log/{log,encoder,checkpoint};
                              imports wasi:*@0.2.9)
```

- **Guest** — `tests/e2e-audit-wasm/guest/`. A `cdylib` that declares
  a two-import + one-export world: imports `wasmos:audit/audit@0.1.0`
  (the surface it actually emits through) and
  `secure-log:log/log@0.1.0` (used exactly once at the start of
  `smoke.run()` to call `open(<path>)` so the file backend is
  initialized before the first `audit.append` — the audit-provider
  deliberately does NOT open the underlying store, per its module
  docs). Exports `smoke.run() -> result<string, string>`.
- **Audit provider** — `crates/wasmos-audit-provider`. Already a
  cdylib. Imports `secure-log:log/{log,encoder}`,
  `wasmos:host/invocation-context`, `wasmos:host/audit-scope`,
  `wasi:random/random`. Exports `wasmos:audit/audit`. Canonically
  CBOR-encodes the ADR-0016 envelope per
  [ADR-0016](../adr/0016-wasmos-audit-v1.md) and forwards to
  `secure-log:log/log.append` with `payload_encoding =
  "wasmos-audit-cbor-v1"`. Fail-closed on backend errors (§Load-
  bearing invariants #4) — a panic here traps the guest instance.
- **Secure-log runtime component** — `~/git/secure-log/dist/secure-log-file.wasm`.
  Composed by `~/git/secure-log/scripts/build-components.sh` from
  `secure-log-component` + `secure-log-store-file` + `secure-log-keystore-software`.
  Exports `secure-log:log/{encoder,log,checkpoint}@0.1.0` + a
  `tegmentum:log/logger@0.1.0` sink. Persists append-only JSONL
  operations to a WASI file (path passed via `open(config)`).
- **Host** — `tests/e2e-audit-wasm/host/`. Wasmtime 47 embedder that
  loads the composed `.wasm`, wires WASI + the ADR-0018
  `wasmos:host/{invocation-context,audit-scope}` imports via
  `wasmos_runtime::host_invocation::add_to_linker`, installs an
  `InvocationScope` (`producer = "wasmos.audit-e2e-wasm.guest"`,
  fixed `invocation-id` for reproducibility, `stream-id =
  "e2e:audit:wasmos.audit-e2e-wasm.guest"`), calls `smoke.run()`,
  and asserts on the returned Ok. The stretch assertion re-opens
  the JSONL file the guest wrote and counts records with
  `payload_encoding = "wasmos-audit-cbor-v1"`.

## How it gets composed

**Tool:** `wac compose`, driven by a recipe file at
[`tests/e2e-audit-wasm/fixtures/compose.wac`](../../tests/e2e-audit-wasm/fixtures/compose.wac).

`wac plug` (the shorthand used by the chronos-wasm32 sibling smoke)
does not work for this graph: the guest AND the audit-provider both
import `secure-log:log/log`, and a single `wac plug` invocation
instantiates each plug once per import consumer — producing TWO
independent secure-log-file instances. The guest's `log.open(<path>)`
call then lands on one instance while the audit-provider's
`log.append(...)` lands on a second, fresh instance that trips
`secure-log-store-file`'s
`"file store not initialized: call init first"` panic on the first
append. `wac compose` lets us name one shared `secure-log-file`
instance and wire the same handle into both consumers.

```sh
wac compose \
    -d secure-log:file=$HOME/git/secure-log/dist/secure-log-file.wasm \
    -d wasmos:provider=crates/wasmos-audit-provider/target/wasm32-wasip2/release/wasmos_audit_provider.wasm \
    -d wasmos:guest=tests/e2e-audit-wasm/guest/target/wasm32-wasip2/release/wasmos_audit_e2e_wasm_guest.wasm \
    -o tests/e2e-audit-wasm/fixtures/composed.wasm \
    tests/e2e-audit-wasm/fixtures/compose.wac
```

At resolve time:

- The guest's `wasmos:audit/audit@0.1.0` import matches the audit-
  provider's export.
- The guest's `secure-log:log/log@0.1.0` import is wired to the
  same `sl` instance the audit-provider sees.
- The audit-provider's `secure-log:log/{log,encoder}@0.1.0` imports
  are wired to the same shared `sl` instance.
- The audit-provider's `wasi:random/random@0.2.9` import falls
  through to the composed component's imports (satisfied on the
  host side via `wasmtime_wasi::p2::add_to_linker_async`).
- The audit-provider's `wasmos:host/{invocation-context,audit-scope}
  @0.1.0` imports fall through to the composed's imports (satisfied
  on the host side via `wasmos_runtime::host_invocation::add_to_linker`).
- The secure-log-file's `wasi:*@0.2.9` imports fall through to the
  composed's imports (satisfied by `wasmtime_wasi::p2::add_to_linker_async`).

## Secure-log-component compatibility finding

`~/git/secure-log/crates/secure-log-component/wit/world.wit` defines:

```wit
package secure-log:core-signing@0.1.0;

world secure-log-core-signing {
    import secure-log:log/store@0.1.0;
    import keys:keystore/signer;

    export secure-log:log/encoder@0.1.0;
    export secure-log:log/log@0.1.0;
    export secure-log:log/checkpoint@0.1.0;
    export tegmentum:log/logger@0.1.0;
}
```

The two interfaces the wasmos-audit-provider needs
(`secure-log:log/log@0.1.0` + `secure-log:log/encoder@0.1.0`) are
both in the export list. **World shapes match; no WIT adapter needed
on the secure-log side.**

`~/git/secure-log/dist/secure-log-file.wasm` (the composed core +
file store + software keystore) verified via `wasm-tools component
wit`:

- Exports `secure-log:log/{encoder,log,checkpoint}@0.1.0` +
  `tegmentum:log/logger@0.1.0` — the ones the audit-provider imports
  are all covered.
- Imports only `wasi:*@0.2.9` + a self-referential
  `secure-log:log/encoder@0.1.0` (harmless — wac plug either
  self-loops it or the composed engine resolves it internally).

The `~/git/secure-log/dist/secure-log-sqlite.wasm` variant
additionally imports `sqlite:extension/*` + `sqlite:wasm/extension-loader`
from the sqlink SQLite engine. Using that variant would require
composing the sqlink SQLite component into the graph too — a follow-
up scoped out of the initial smoke.

## What the smoke asserts

Baseline (always):

1. The composed component loads + instantiates cleanly under
   wasmtime 47 with the wasi:p2 + wasmos:host/* linker registrations.
2. `smoke.run()` returns `Ok("audit ok: 3 events sealed")` — meaning:
   - `secure-log:log/log.open(<tempdir>/audit.log)` succeeded (file
     backend initialized).
   - Three `audit.append(event)` calls did not trap (audit-provider's
     ADR-0016 §Load-bearing invariants #4 fail-closed panic would
     surface as a wasmtime trap).
3. The JSONL file at `<tempdir>/audit.log` exists on the host side.
4. The file contains ≥ 3 occurrences of the `wasmos-audit-cbor-v1`
   payload-encoding tag (one per sealed record).

Assertion #4 is the "assert on sealed record" stretch goal named
in the task brief. It's implemented via straight
`std::fs::read_to_string` + substring count — no `SqliteSecureLogStore
::open(...)` round-trip is needed because the file backend is
JSONL and human-readable. The equivalent SQLite read-back path
(reopening `secure-log-sqlite.wasm`'s SQLite file with native
rusqlite) would be cleaner in v0.2 once the SQLite composition
lands.

## Resolved prerequisites (retained for archaeological reference)

### 1. Operator: build the fixture — resolved

Same shape as the chronos-wasm32 harness — the composed `.wasm` is
not committed; operator runs the recipe in
[`tests/e2e-audit-wasm/README.md`](../../tests/e2e-audit-wasm/README.md)
once per change. The `#[test]` no longer needs `#[ignore]` — it
detects a missing fixture, prints the recipe as a `skipping ...`
diagnostic, and returns cleanly so plain `cargo test` passes on a
fresh checkout without the fixture.

### 2. WASI-version alignment across the three components — resolved

The audit-provider's vendored `wasi:random` was on `@0.2.0` while
`~/git/secure-log/dist/secure-log-file.wasm` imports `wasi:*@0.2.9`.
Resolved on 2026-08-03 by bumping the package header in
`crates/wasmos-audit-provider/wit/deps/wasi-random/random.wit` line 1
from `wasi:random@0.2.0` to `wasi:random@0.2.9` (plus the two
references in `wit/world.wit` and a comment in `src/lib.rs`). The
audit-provider's use of `wasi:random.get_random_bytes(16)` is
unchanged between the two versions.

### 3. Host-side WASI-preopen quirk — verified

`WasiCtxBuilder::preopened_dir(host_path, "/scratch", ...)` in the
host driver maps a per-test tempdir to `/scratch` in the guest.
The guest's `secure-log:log/log.open("/scratch/audit.log")` config
resolves through the WASI filesystem preopens — verified working on
2026-08-03 with `secure-log-store-file`'s
`std::fs::OpenOptions::new().create(true).append(true).open(path)`
path. The wac composition does not filter the preopen fd.

## Follow-up: payload-encoding tag

The `wasmos-audit-provider` crate CBOR-encodes its ADR-0016
envelope and stamps the string constant
`PAYLOAD_ENCODING_TAG = "wasmos-audit-cbor-v1"` for the encoding
identity of its payload (`crates/wasmos-audit-provider/src/encoding.rs`),
but the `secure-log:log/log.append@0.1.0` API does not currently
accept a per-record `payload-encoding` argument — it only takes
`stream-id`, `event-type`, `severity`, `producer`, and `payload`
(`crates/wasmos-audit-provider/wit/deps/secure-log/log.wit`
line 167). secure-log-file therefore records each entry with its
backend-default `payload_encoding = "cbor"` string rather than
the wasmos-audit v1 tag.

The smoke's stretch assertion sidesteps this by keying off two
runtime-attested fields that secure-log-file DOES preserve:

- The `producer = "wasmos.audit-e2e-wasm.guest"` string, stamped
  by the runtime via `wasmos:host/invocation-context.current()`
  and threaded through by the audit-provider — the assertion that
  ≥3 records carry this producer proves the ADR-0018 handoff
  worked end-to-end.
- The three `event_type` values (`chronos.job.create`,
  `capability-authority.grant.create`, `kv.key.delete`) — one
  assertion per kind proves all three outcome arms round-tripped.

Threading `wasmos-audit-cbor-v1` all the way to the sealed record
is tracked as an upstream secure-log follow-up (either add
`payload-encoding` to `log.append` or route the audit-provider
through `encoder.encode-entry` + a manual store append). Neither
gates this harness.

## Why this mirrors the chronos smoke pattern

Deliberately identical layout so an operator who has run the chronos
smoke can run this one without re-learning the shape:

| Piece                          | chronos smoke                         | audit smoke                                       |
|--------------------------------|---------------------------------------|---------------------------------------------------|
| Top-level `Cargo.toml`         | workspace, members = [host]           | workspace, members = [host]                       |
| `guest/Cargo.toml`             | own workspace, cdylib                 | own workspace, cdylib                             |
| Backend runtime component      | sqlink SQLite library                 | secure-log-file                                   |
| Provider component (if any)    | (none — chronos directly imports)     | wasmos-audit-provider                             |
| Host wasmtime imports          | wasi:p2 only                          | wasi:p2 + wasmos:host/{invocation-context,scope}  |
| `#[ignore]` gate reason        | fixture missing on clean checkout     | fixture missing on clean checkout                 |
| Read-back verification         | via WIT SqliteStore (in-guest)        | via file read (on host)                           |

The chronos smoke shipped `#[ignore]`-gated with three prerequisites
open at scaffold time (tokio LocalSet bridge, chrono clock, uuid v7).
This one ships with the WASI-version alignment prerequisite open,
under the same "scaffold + document + let the operator drive to
green" posture.
