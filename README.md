# zenoh-wasm

<!--
  Nightly badge — currently disabled pending M41-badge-hosting-fix
  setup. The workflow at `.github/workflows/nightly-status.yml` now
  mirrors `.github/badges/nightly.json` to a public gist (so
  shields.io can fetch anonymously despite this repo being private),
  but the gist ID and PAT must be provisioned out-of-band before the
  badge line below can be uncommented. Once the repo secrets
  NIGHTLY_BADGE_GIST_ID + NIGHTLY_BADGE_GIST_PAT are configured, and
  the gist has been seeded with a `nightly.json` file, replace
  <GIST_USER>/<GIST_ID> below with the real values and delete this
  comment block. See docs/milestone-41-badge-hosting-fix.md for the
  full setup recipe.

[![Nightly](https://img.shields.io/endpoint?url=https://gist.githubusercontent.com/<GIST_USER>/<GIST_ID>/raw/nightly.json)](https://github.com/tegmentum/zenoh-wasm/issues?q=is%3Aissue+is%3Aopen+label%3Anightly-status)
-->

Rolls the last seven scheduled `cross-browser.yml` runs (chromium × firefox
× webkit) into an "X/N green" summary; the badge links to the pinned
`nightly-status` tracking issue that carries the full 7-day per-browser
table. See `docs/milestone-30-nightly-badge.md`,
`docs/milestone-31-readme-badge.md`, and
`docs/milestone-41-badge-hosting-fix.md`.

A wasm-native build of [Eclipse Zenoh](https://zenoh.io/) 1.9.0. The Zenoh
protocol engine runs *as WebAssembly* — the same protocol crate binary
runs in a native binary, under `wasmtime` as a `wasm32-wasip2` component,
and (with the browser Runtime + WebSocket link) inside a browser. There
is no JS/TS client, no REST façade, no protocol translation — a wasip2
guest opens a real Zenoh session against an unmodified native `zenohd`
router, walks the same Init/Open FSM, and speaks the same wire bytes.

The project is a **staged patch chain against the pinned upstream tag
1.9.0** plus a small set of portable-adapter crates in this outer
workspace. It is deliberately not a fork: 17 narrow, upstreamable
patches under `patches/` cfg-split wasm-hostile surface out of upstream
Zenoh; nothing in `upstream/zenoh/` is modified in place. The wasm story
is additive.

## What's here

```
crates/          Outer workspace: portable-link trait, runtime abstraction,
                 memory / wasi-tcp / browser-ws Link impls, native + reverse
                 adapters bridging our portable trait to upstream's own,
                 and three demo binaries (M4a native, M4b wasip2, M4c
                 browser skeleton).
docs/            Design records — the audit that started it, per-milestone
                 decision records, WASI capability map, M4* runtime witnesses.
patches/         17 patches against upstream Zenoh 1.9.0. Every one is
                 minimal, cfg-gated, and preserves native behaviour bit-for-
                 bit. See PROJECT_STATUS.md for the per-patch summary.
scripts/         Turnkey reproducers (`m4b-e2e.sh`).
upstream/zenoh/  Submodule pinned at tag 1.9.0 (commit 81c6c933b). Never
                 modified in place; patches applied on demand.
```

Cargo hygiene note: `crates/zenoh-native-link-adapter`,
`crates/zenoh-wasm-link-external`, `crates/zenoh-wasm-m4a-demo`, and
`crates/zenoh-wasm-m4b-demo` are `workspace.exclude`d standalone
workspaces because of [rust-lang/cargo#14645][cargo14645] (workspace
inheritance mis-resolves across nested workspaces). Documented in
`docs/wasm-portability-audit.md` §12; check each standalone with
`cargo check --manifest-path crates/<name>/Cargo.toml`.

[cargo14645]: https://github.com/rust-lang/cargo/issues/14645

## Try it

Every demo below assumes the submodule is normalized and every patch is
applied on top:

```sh
git submodule update --init --recursive upstream/zenoh
git -C upstream/zenoh describe --tags     # must print `1.9.0`
git -C upstream/zenoh apply ../../patches/00*.patch
```

### Native (aarch64-apple-darwin, x86_64-unknown-linux-gnu)

Milestone 4a: outer-workspace binary opens a real upstream TCP link to a
native `zenohd`, registers it via `ExternalLinkRegistry`, drives the
Zenoh Init/Open FSM through the `transport_external` path, and echoes a
message through the router.

```sh
# Terminal A
cargo build --release --manifest-path upstream/zenoh/zenohd/Cargo.toml
upstream/zenoh/target/release/zenohd --no-multicast-scouting -l tcp/127.0.0.1:7447

# Terminal B
cargo run --manifest-path crates/zenoh-wasm-m4a-demo/Cargo.toml
```

Expected: `[m4a-demo] SUCCESS: subscriber received hello from M4a ...`,
exit 0. See `docs/milestone-4a-native-zenohd-interop.md` for the full
recipe and diagnostics.

### `wasm32-wasip2` (under wasmtime)

Milestone 4b: wasip2 guest opens a `wasi:sockets/tcp` connection to a
native `zenohd`, opens a Zenoh session, subscribes, publishes, receives
its own echo through the router. The turnkey reproducer builds `zenohd`
and the demo if missing, boots the router with trace logging, runs the
guest under `wasmtime run -S inherit-network -S tcp`, and tears
everything down on exit:

```sh
bash scripts/m4b-e2e.sh
```

Expected: `[m4b] demo complete: PASS`, exit 0. Server-side trace shows
the full `InitSyn / InitAck / OpenSyn / OpenAck / New transport opened`
FSM. See `docs/milestone-4b-end-to-end-run.md`.

Manual two-terminal recipe available in the same doc; overrides:
`ZENOH_ENDPOINT`, `ZENOH_M4B_ADDR`, `RUST_LOG`.

### `wasm32-unknown-unknown` (browser)

Milestone 4c landed the browser-side `Link` impl (`BrowserWsLink` over
`web_sys::WebSocket`). Compile-check on all three workspace targets is
green, and the test binary compiles under `wasm-bindgen-test`; a
turnkey browser runner and an end-to-end interop demo against `zenohd`
in `--listen ws/…` mode are the M4c follow-up work. See
`docs/milestone-4c-browser-websocket-link.md` and (once written)
`docs/milestone-4c-browser-websocket-run.md`.

## Achievement

As of the 17-patch chain (0001–0017) landed on `main`, a
`wasm32-wasip2` guest binary opens a real Zenoh 1.9.0 session against
an unmodified native `zenohd` router, over the guest's own
`wasi:sockets/tcp` connection, and completes a subscribe / publish /
receive-own-echo round-trip through the router. The router observes a
byte-perfect Zenoh 1.9.0 client on the wire — every bit of the
Init/Open FSM identical to what a native `zenoh-link-tcp` client would
emit — and installs a `TransportUnicast` for the guest identically to
how it would for any native peer. This is the audit §5 step 7 exit
criterion, met with a live runtime witness (`docs/milestone-4b-end-to-end-run.md`
§3.3).

The path to that witness is 17 narrow upstream patches (runtime
featureset, filesystem excision, socket2 gating, event-listener
stubbing, orchestrator scouting gate, `Session::drop` fix,
`transport_external` scheme + registry, nested-`block_on` audit fixes,
and a `spawn_blocking` cfg-split), plus four outer crates: a portable
`Link` trait, an in-memory reference impl, a `wasi:sockets/tcp` impl,
and two adapter crates that let upstream's `LinkUnicastTrait` and our
portable `Link` compose in both directions. The full inventory is in
`PROJECT_STATUS.md`.

## Design docs

For a top-level index of every `docs/milestone-*.md` landing record
(chronological table + topic index + cross-milestone chain
highlights), see **[`docs/MILESTONES.md`](docs/MILESTONES.md)**.

The reading order for a new maintainer:

- **`docs/wasm-portability-audit.md`** — the origin story. Milestone 0's
  evidence-driven audit of *why* upstream Zenoh 1.9.0 cannot build on
  wasm today, bucketed by capability, with the sequencing that seeds
  every subsequent milestone. Postscripts §8–§12 record the M1, M2,
  worktree-drift, and Cargo #14645 findings.
- **`docs/wasi-capability-map.md`** — companion to the audit. Every
  audit-bucket blocker cross-referenced against WASI Preview 2
  interfaces. Recommends three tiers: direct WASI use, wrap-with-WIT
  defaulted to WASI, bespoke WIT only. Referenced heavily in the M5
  plan.
- **`docs/milestone-2-link-abstraction.md`** (+ `-2b-runtime-abstraction`,
  `-2c-native-link-adapter`, `-2d-wasi-tcp-link.md`) — the M2 design
  records: portable `Link` and `Runtime`/`Clock`/`Random` traits, the
  native adapter, the wasip2 TCP impl.
- **`docs/milestone-3-plan.md`** — the M3 design record and the plan of
  record for the whole "let upstream Zenoh accept a portable link at
  session-open time" work. Section 5.5 is the M4-followup patches ledger.
  Section 8 seeds M4a / M4b / M4c. Section 4 has the strategy
  comparison that picked `transport_external` over alternative injection
  points.
- **`docs/milestone-3-outer-reverse-adapter.md`** — decision record for
  the M3 outer-workspace crate (`PortableLink`).
- **`docs/milestone-4a-native-zenohd-interop.md`** — M4a decision record
  and live-witness diagnostics.
- **`docs/milestone-4b-wasip2-tcp-interop.md`,
  `docs/milestone-4b-end-to-end-run.md`,
  `docs/milestone-4b-nested-block-on-audit.md`,
  `docs/milestone-4b-spawn-blocking-audit.md`** — the M4b record. The
  design record, the live-run report against real `zenohd`, and the two
  systematic audits that produced patches 0016 and 0017.
- **`docs/milestone-4c-browser-websocket-link.md`** — M4c design and
  compile-only witness.
- **`docs/milestone-5-plan.md`** — the next architectural milestone:
  Component Model packaging. WIT surface, composition recipe, phasing.

## License / status

Inherited from upstream Zenoh: **EPL-2.0 OR Apache-2.0** (see
`upstream/zenoh/LICENSE`; every source file in this workspace repeats
the SPDX header). Status: pre-1.0, tracking upstream Zenoh 1.9.0. The
patches under `patches/` are structured to be individually upstreamable
to `eclipse-zenoh/zenoh` when their scope stabilises; the outer crates
are shaped to keep working whether they are or not.

Copyright headers: the project's crates are marked as Zenoh-Wasm
authors; upstream Zenoh copyright is ZettaScale Technology.
