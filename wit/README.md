# WIT tree

wit-parser's package-resolution convention requires the primary
package at the `path:` root and dependency packages under `deps/`.
That constraint means the packages here can't be filesystem-grouped
into `portable/` and `backends/` subdirectories without introducing
placeholder packages or per-package `bindgen!` path lists. The
layering is instead documented here.

## Package groups

### Backend-specific (this repo's local backends)

Wire-level interfaces coupled to a particular runtime substrate.
Each backend adapter (`adapter-*.wasm`) translates the portable
frontend into calls against exactly one of these:

- `host:wasmtime@0.10.0` / `@0.11.0` — the wasmtime driver.
  0.10.0 is the LTS surface (files at this repo's `wit/` root; primary
  package for the crate's `bindgen!`); 0.11.0 is the delta with
  additions since (`wit-latest/`).
- `host:js@0.1.0` — browser / V8 host imports (matches the
  `@tegmentum/wasi-polyfill` runtime).

Future backends (`host:wamr`, `host:wasmedge`, `host:firecracker`)
land here as they arrive; each ships alongside its adapter component.

### Portable frontend + backend-agnostic middle

Interfaces that any consumer of the runtime abstraction speaks,
independent of substrate. Backend adapters import from these; the
runtime-layer guest exports through them; admission decisions
materialise output into them.

- `wasmos:runtime@0.1.0` — the portable runtime frontend
  (create-runtime / load-component / instantiate-with-caps / invoke).
- `wasmos:admission@0.1.0` — the guest-exported admission-decision
  contract (allow / deny with cap narrowing). Pure policy, cannot
  instantiate.
- `wasmos:manifest@0.1.0` — manifest format shared across seed /
  runner tooling.
- `host:bootstrap@0.1.0` — one-shot startup handoff (artifacts +
  args).
- `host:caps@0.1.0` — coarse cap-name taxonomy query
  (granted / has / require).
- `host:grants@0.1.0` — structured per-interface capability grants
  (list-grants / grants-for-interface / require). Populated by an
  admission decision; opaque provenance keeps the interface
  admission-system-agnostic.
- `host:artifact-fetch@0.1.0` — content-addressed byte fetch
  (`fetch(digest) -> result<bytes, error>`). Used by admission
  controllers and verify pipelines that receive a digest by name
  and need the actual bytes. Host verifies hash before returning;
  digest-scheme-agnostic (blake3 / sha256 / other, host's
  responsibility to recognise).
- `host:onnx-runtime@0.1.0` — native ONNX Runtime session capability
  (`session.load / .run / .input-names / .output-names`) that wasm
  providers wrapping ORT-compiled graphs import. Wasmos ships the
  WIT so components declaring the import resolve when loaded through
  `wasmos-runtime`; the runtime implementation is supplied by the
  embedder (ORT is a C++ library and cannot compile to
  `wasm32-wasip1`). Vendored verbatim from cognition's
  `wit-packages/host-onnx-runtime/` (see cognition's
  `docs/wasmos-integration-plan.md` §5 Q1 for the ownership split).
- `host:control-plane@0.1.0` — actor lifecycle exports
  (init / handle / shutdown + optional inspect).
- `compose:dynlink@0.1.0` — WASM-side composition primitives.
- `sys:compose` — composition-time blob store, events, exec.

### External / vendored

- `wasi:random@0.2.0` (`deps/wasi-random/`) — vendored subset of the
  upstream `wasi:random` package. Present so nested-guest demos can
  import cap-gated randomness end-to-end without pulling the full
  WASI tree.
- `fortunecookie:admission-config@0.1.0`
  (`deps/fortunecookie-admission-config/`) — vendored from the
  FortuneCookie repo (`spec/FC-0025`, `wit/admission-config/`).
  Needed by wasmos's admission-controller loader when the loaded
  controller is FortuneCookie's `fc-admission.wasm`; the loader
  implements this interface to hand fc-admission a trust config at
  instantiation time. Kept as a vendored copy pending a shared
  distribution mechanism for cross-project WITs.

## Why the flat layout

The WIT ecosystem's directory convention (primary `.wit` at root,
`deps/<package>/*.wit` for others) is baked into every parser we
consume. Nesting by group would require synthetic placeholder packages
at each nesting level, plus extra `path:` list arguments in every
`bindgen!` call — cost that outweighs the visual grouping benefit.
Grouping is instead signalled by package name prefix (`host:*`,
`wasmos:*`, `compose:*`, `sys:*`) and this README.
