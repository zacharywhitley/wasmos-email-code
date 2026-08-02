# elena-wasm

WasmOS–Elena Reactive UI Integration.

A progressively enhanced, reactive browser UI whose application logic executes
as portable WasmOS components. HTML is rendered before JavaScript initialises;
authoritative application state lives in WebAssembly components or actors, not
in the DOM; incremental patches update a native-DOM projection controlled by
Elena Progressive Web Components.

## Status

Phase 1 in progress: local browser reactive view. See [PLAN.md](PLAN.md) for
scope, deliverables, and the six-phase delivery plan.

## Repository layout

```
wit/                — wasmos:ui@0.1.0 WIT package + browser-ui world
crates/             — Rust crates (view runtime, provider, projection helpers,
                      generated types, test components)
packages/           — JS packages (@wasmos/protocol, dom-patcher, browser,
                      elena, test-harness)
examples/           — runnable example applications
tests/              — cross-cutting integration/browser/security tests
```

## Building

Requires:

- **Rust stable** (matching `~/git/wasmos`).
- **Node 22 LTS** and **pnpm 9**.
- **`wit-js-bindgen`** built from `~/git/wit-js-bindgen`. See its README for
  build instructions.
- **`~/git/wasmos`** checked out as a sibling; Rust crates here reference
  wasmos crates via `path = "../../../git/wasmos/..."`.

```
just check          # cargo check --workspace
just test           # cargo test --workspace
just js-build       # pnpm -r build
just gen-protocol   # regenerate @wasmos/protocol from wit/
just all            # everything
```

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option — matching `~/git/wasmos`.
