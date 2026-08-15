# Hand-authored fixtures for the Option E Phase 2c transpile tests

Every fixture in `tests/fixtures/wasm/8*.wasm` is hand-authored (no
compiler emission) so the transpile test suite can drive the emitter
through known-shape corners without depending on cargo-component or a
Rust guest toolchain.

## 80-two-modules.wasm — cross-module wiring

Direct component-form WAT (this file:
[`80-two-modules.wat`](80-two-modules.wat)). Two core modules; module
`$app` imports `env.add` from module `$lib`. Rebuild:

```sh
wasm-tools parse \
  tests/fixtures/wat/80-two-modules.wat \
  -o tests/fixtures/wasm/80-two-modules.wasm
```

## 81-host-imported.wasm — canon-lowered host trampoline

Direct component-form WAT ([`81-host-imported.wat`](81-host-imported.wat)).
Component-level import `log-i32` is `canon lower`-ed into a synthetic
core instance whose `log` export the core module imports as
`env.log`. Rebuild:

```sh
wasm-tools parse \
  tests/fixtures/wat/81-host-imported.wat \
  -o tests/fixtures/wasm/81-host-imported.wasm
```

## 82-imported-resource.wasm — imported resource type

Built via `wasm-tools component embed` + `wasm-tools component new`
from a WIT world + a core-wasm text source. Not committed as WAT
since the source is two files (WIT + core WAT) — recorded here as
a shell fragment for regeneration.

```sh
cat > /tmp/counter.wit <<'WIT'
package local:demo;

interface counter {
  resource session {
    increment: func() -> u32;
  }
}

interface app {
  use counter.{session};
  tick: func(h: borrow<session>) -> u32;
}

world w {
  import counter;
  export app;
}
WIT

cat > /tmp/counter.wat <<'WAT'
(module
  (import "local:demo/counter" "[method]session.increment" (func $inc (param i32) (result i32)))
  (import "local:demo/counter" "[resource-drop]session"    (func $drop (param i32)))
  (memory (export "memory") 1)
  (func (export "local:demo/app#tick") (param i32) (result i32)
    local.get 0
    call $inc)
)
WAT

wasm-tools component embed --world w /tmp/counter.wit /tmp/counter.wat \
  -o /tmp/counter.embed.wasm

wasm-tools component new /tmp/counter.embed.wasm \
  -o tests/fixtures/wasm/82-imported-resource.wasm
```
