# wasmos-cosmonic-smoke

Cosmonic campaign C1 smoke component. The thinnest useful artifact
that answers:

> Can WasmOS execute as an ordinary Cosmonic workload at all?

## Build

```sh
cargo component build --release --target wasm32-wasip2
# produces target/wasm32-wasip2/release/wasmos_cosmonic_smoke.wasm
```

## Deploy on Cosmonic Desktop

```sh
# Push to an OCI registry you + wasmCloud can both pull from.
oras push <registry>/wasmos/cosmonic-smoke:<version> \
    target/wasm32-wasip2/release/wasmos_cosmonic_smoke.wasm:application/vnd.wasm.component.v1+wasm

# The deploy/cosmonic/desktop/workload.yaml points at that image.
wash app deploy deploy/cosmonic/desktop/workload.yaml
wash app logs smoke
```

## Expected output

One JSON object on stdout, then clean exit. Example:

```json
{
  "schema": "wasmos-cosmonic-smoke/v1",
  "boot_wall_clock_seconds": 1759795200,
  "boot_wall_clock_nanoseconds": 123456789,
  "probes": {
    "clocks_wall_clock": "ok",
    "random": "ok",
    "environment_count": 4,
    "arguments_count": 0
  },
  "random_16_hex": "f3a9...",
  "environment_keys": ["WASMCLOUD_HOST_ID", "PATH", "..."],
  "arguments": []
}
```

**Secrets protection:** only environment *keys* appear in the
output, never values. If an operator setup leaks a secret into env
vars, this component won't echo it.

## Imports

Narrow WASI 0.2 preview-2 slice only — no wasmos-core deps:

- `wasi:cli/{environment,exit,stdout,stderr}@0.2.0`
- `wasi:clocks/wall-clock@0.2.0`
- `wasi:random/random@0.2.0`
- `wasi:io/{streams,error}@0.2.0`

The compatibility-report §1.2 operator records whether wasmCloud
in Cosmonic Desktop exposes these at the pinned 0.2.0 version or
at a later minor (0.2.N). A mismatch means the operator either
rebuilds the smoke with a different pinned version or we accept
a wit-bindgen regen as the first "friction" finding.

## What the smoke deliberately does NOT do

- No HTTP outbound call (C4 territory).
- No persistent filesystem write (C5 territory).
- No child-component instantiation (critical C1.3.1 test — needs a
  separate follow-up slice; see the compatibility report).
- No WasmOS runtime inside this component (C1 proves the OUTER
  shell works; the full WasmOS smoke is a follow-up component
  wasmos-cosmonic-wasmos-smoke that imports the runtime abstraction).

## Nested-component test (C1 §3.1 critical)

The design flags child-component execution as "likely the first
important architectural boundary." The current smoke stops at
`enumerate + probe + exit` deliberately — the nested test needs:

1. A trivial `wasmos:cosmonic-smoke/child.wit` world.
2. A second component built from this crate's workspace exporting
   that world.
3. A compose step producing one combined artifact.

Operators who want to run that test slice today should file an
issue; the compose step is pending a Phase-3 follow-up where the
exact wasmCloud nesting mechanism (component composition vs
sibling workload) is picked. The §3.1 field in the compatibility
report captures the operator's observation.
