# wasmos-audit wasm32-wasip2 end-to-end integration harness

**Status:** SCAFFOLDED — the wasm-guest, native host driver, and
composition/runner story are in place. The smoke test does **not**
currently run end-to-end; the composition step + one known WASI-
version-alignment issue remain (§ Remaining prerequisites). See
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

**Tool:** `wac plug` (already used in
[`chronos-wasm32-e2e-harness.md`](./chronos-wasm32-e2e-harness.md)
and across `tests/e2e_sandwich_http.rs`, `tests/e2e_zerofs.rs`).
Two `--plug` flags apply left-to-right; `wac` resolves transitives.

```sh
wac plug \
    --plug wasmos_audit_provider.component.wasm \
    --plug secure-log-file.wasm \
    wasmos_audit_e2e_wasm_guest.component.wasm \
    -o composed.wasm
```

At resolve time:

- The guest's `wasmos:audit/audit@0.1.0` import matches the audit-
  provider's export.
- The guest's `secure-log:log/log@0.1.0` import matches the
  secure-log-file's export.
- The audit-provider's `secure-log:log/{log,encoder}@0.1.0` imports
  also match the secure-log-file's exports (transitive).
- The audit-provider's `wasi:random/random@0.2.0` import falls
  through to the composed's imports — see § Known compatibility
  gap for the version drift issue this raises.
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

## Remaining prerequisites

### 1. Operator: build the fixture

Same shape as the chronos-wasm32 harness — the composed `.wasm` is
not committed; operator runs the recipe in `tests/e2e-audit-wasm/
README.md` once per change. The `#[ignore]`-gated `#[test]` prints
the recipe on missing-fixture panic.

### 2. WASI-version alignment across the three components

`wasmos-audit-provider/wit/deps/wasi-random/random.wit` line 1 —
`package wasi:random@0.2.0;`. `~/git/secure-log/dist/secure-log-file.wasm`
imports `wasi:*@0.2.9`. `wac plug` may reject the graph on version-
mismatch grounds even though the interface shapes are identical
between 0.2.0 and 0.2.9.

Fix options:

- **Preferred**: bump the vendored `wasi:random` in the audit-provider
  to `0.2.9` — a one-line package header edit + provider re-build.
  The audit-provider's use of `wasi:random.get_random_bytes(16)` is
  unchanged between the two versions.
- **Fallback**: land a WIT-adapter pass that lifts audit-provider's
  wasi:random import to 0.2.9 in the composed .wasm, without
  touching the crate itself.

Per the task's non-negotiables the audit-provider crate is not
touched in this scaffold; the version-bump fix lands as a separate
scoped commit.

### 3. Host-side WASI-preopen quirk

`WasiCtxBuilder::preopened_dir(host_path, "/scratch", ...)` in the
host driver maps a per-test tempdir to `/scratch` in the guest.
The guest's `secure-log:log/log.open("/scratch/audit.log")` config
resolves through the WASI filesystem preopens. `secure-log-store-file`
uses `std::fs::OpenOptions::new().create(true).append(true).open(path)`
which routes through wasi:filesystem — this should just work, but
is worth flagging in case the wac plug composition ends up filtering
the preopen fd (unlikely — preopens are per-instance not per-import).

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
