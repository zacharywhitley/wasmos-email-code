# Toolchain pins

Every dependency version below is written with Cargo's `=` equality
operator so semver-compatible bumps do **not** happen automatically
on `cargo update`. Each bump lands as an explicit commit that names
the version and the reason.

## Runtime

| Crate           | Pin        | Rationale                                                                                                                                  |
|-----------------|------------|--------------------------------------------------------------------------------------------------------------------------------------------|
| `wasmtime`      | `=47.0.2`  | Milestone 18 was scoped and validated against this exact release. Bumps require re-running the M18.9 regression harness.                   |
| `wasmtime-wasi` | `=47.0.2`  | Must match `wasmtime` major/minor/patch — the shared trait surface changes across releases without semver signal.                          |
| `wgpu`          | `=26.0.1`  | Latest stable 26.x on crates.io at the M18.2 pin date. Chosen for API stability with wasmtime 47.x and coverage of the WIT texture-format set (including v0.8's BC/ETC2/ASTC compressed families gated behind `texture-compression-*` features on wgpu). |
| `pollster`      | `=0.4.0`   | Trivial `block_on` shim — no async runtime required for the block-on-completion model this host uses.                                     |
| `anyhow`        | `=1.0.104` | Error type for the standalone binary path only; interior WIT trait impls surface `browser:webgpu/types.gpu-error` variants directly. Bounded to `>=1.0.103` by wasmtime-internal-component-macro 47.0.2. |
| `bytemuck`      | `=1.24.0`  | Zero-copy view of `list<u8>` payloads into wgpu's `&[u8]` API surface (buffer writes / mapped-range copies).                              |
| `tokio`         | `=1.53.1`  | Required by `wasmtime-wasi`'s p2 preview surface — even though this host is block-on, wasi async plumbing needs a runtime handle. Bounded to `>=1.51.1` by wasmtime-wasi 47.0.2. |

## Bit-identity aim vs. browser lane

The browser lane of the same WIT contract runs against the browser's
own WebGPU implementation (Dawn on Blink, wgpu-based on Gecko,
WebKit-native on WebKit). This standalone host aims to produce
**byte-identical results** where the spec pins them (buffer layouts,
depth-encoding, index arithmetic) so a component's numeric outputs
match across lanes.

Where the spec permits implementation freedom (adapter selection,
present pacing, driver-side blending precision beyond spec
tolerance), the two lanes may diverge — those divergences are the
responsibility of the consuming test harness, not this crate.

## Bumping a pin

1. Change the `=X.Y.Z` value in `Cargo.toml`.
2. Update the row in this file with the new pin + reason.
3. Re-run the regression harness (see `docs/milestone-18-plan.md`
   §5.11 in the cognition repo).
4. Commit as `chore(browser-webgpu-host): bump <crate> to <version> — <reason>`.
