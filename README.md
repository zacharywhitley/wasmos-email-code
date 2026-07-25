# browser-wasi

Layer-2 wasm bridge — imports **`browser:*`** (from
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit))
and re-exports **`wasi:*`@0.2.3**. WASI semantics live inside the
wasm; the JS side collapses to booting the bridge and satisfying the
eight `browser:*` interfaces via
[`wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)-emitted
glue against browser globals.

See [ADR-0005 in the wasmos repo](https://github.com/tegmentum/wasmos/blob/main/docs/adr/0005-browser-wasi-bridge.md)
for the full design rationale — where this component sits in the
three-layer sandwich, how it composes with `adapter-wasm-cm` and the
`wasi-p3-*-cm` preview-3 wrappers, and why Rust (not JS).

## Status

**Phase 1 (MVP) — this bootstrap:**

| WASI surface | Status | Backed by |
|---|---|---|
| `wasi:random/random` | Fully implemented | `browser:crypto/random` |
| `wasi:clocks/wall-clock` | Fully implemented | `browser:time/wall` |
| `wasi:clocks/monotonic-clock` `now` / `resolution` | Fully implemented | `browser:time/monotonic` |
| `wasi:clocks/monotonic-clock` `subscribe-instant` / `subscribe-duration` | Traps with `unimplemented!()` | Blocked-pending browser-wit async sleep primitive (audit blocker #1) |
| `wasi:cli/environment` | Fully implemented | `browser:process/{args, env}` |
| `wasi:cli/exit` | Fully implemented (both `exit` and `exit-with-code`) | `browser:process/exit` |
| `wasi:cli/stdin` + `wasi:cli/stdout` + `wasi:cli/stderr` | Fully implemented | `browser:stdio/{stdin, stdout, stderr}` |
| `wasi:io/streams` + `wasi:io/poll` + `wasi:io/error` | Fully implemented (sync-shaped, always-ready pollables) | Locally owned resources |

**Later phases** — `wasi:http` (Phase 2), `wasi:filesystem` (Phase 3),
the rest of the `browser-wit` migration surface (Phase 4). Sockets
are a deliberate non-goal (browsers can't open raw TCP; see
ADR-0005 §Non-goals).

## Layout

```
browser-wasi/
├── Cargo.toml               # workspace (single crate today)
├── LICENSE                  # Apache-2.0
├── README.md
├── justfile                 # build / validate / dist recipes
├── rust-toolchain.toml      # stable + wasm32-unknown-unknown target
└── crates/
    └── browser-wasi/
        ├── Cargo.toml
        ├── src/
        │   └── lib.rs       # all impls (single-file for Phase 1)
        └── wit/
            ├── world.wit
            └── deps/
                ├── browser-crypto/
                ├── browser-time/
                ├── browser-process/
                ├── browser-stdio/
                ├── tegmentum-common/
                ├── wasi-random/
                ├── wasi-clocks/
                ├── wasi-cli/
                └── wasi-io/
```

WIT deps are **vendored** — `browser-wit` is treated as read-only
input. To refresh, copy the updated files from a sibling `browser-wit`
checkout into `crates/browser-wasi/wit/deps/browser-*/`. A future
`just sync-wit` recipe (per ADR-0005 §WIT vendoring) will automate
this via `git subtree`.

## Build

```
git clone https://github.com/tegmentum/browser-wasi
cd browser-wasi
just build
```

Requires:

- `rustup` with the `wasm32-unknown-unknown` target (
  `rust-toolchain.toml` pins it automatically).
- [`wasm-tools`](https://github.com/bytecodealliance/wasm-tools)
  ≥ 1.252 on `PATH` — used to promote the core cdylib into a Component
  Model artefact.
- [`just`](https://github.com/casey/just) is optional; each recipe is
  a thin shell wrapper you can also run by hand.

Output: `target/wasm32-unknown-unknown/release/browser_wasi.component.wasm`.

`just validate` runs `wasm-tools validate` on the artefact and prints
the first 80 lines of the WIT it advertises so export drift is
visible in the recipe log. `just dist` copies the artefact into
`dist/browser-wasi.component.wasm` for downstream consumers.

## Composition

Same `wac plug` build-time pattern the wasmos adapter-wasm-cm uses.

**Route A (Preview 2 only):**

```
wac plug browser-wasi.component.wasm --plug user-guest.wasm -o composed.wasm
```

Remaining imports on `composed.wasm`: only `browser:*`. A JS loader
(`wasmbrowsers`, `wasmworkers`) satisfies them via
`wit-js-bindgen`-emitted glue against browser globals.

**Route B (Preview 3):**

Stack the preview-3 wrappers from
[`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) on top:

```
wac plug wasi-p3-cli-cm.wasm --plug user-guest.wasm | \
  wac plug wasi-p3-clocks-cm.wasm | \
  wac plug wasi-p3-random-cm.wasm | \
  wac plug browser-wasi.component.wasm -o composed.wasm
```

Each `-cm` crate translates its p3 surface to p2 imports; the bridge
satisfies the p2 imports. Full three-level composition is currently
gated on jco's component→core extractor landing (see ADR-0005
§Consequences).

## Dependencies (development)

Sibling repos this depends on for source, not build:

- [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
  — the WIT contracts vendored under `crates/browser-wasi/wit/deps/browser-*/`.
- [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) — the
  WASI 0.2 WIT files vendored under `crates/browser-wasi/wit/deps/wasi-*/`.

Refreshing either requires re-copying the WIT files in the affected
`deps/` subdir; see §Layout above.

## License

Apache-2.0. See [`LICENSE`](LICENSE).
