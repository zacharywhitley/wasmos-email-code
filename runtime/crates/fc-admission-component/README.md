# fc-admission-component

FortuneCookie verify pipeline compiled as a WebAssembly component
that exports `wasmos:admission/control@0.1.0`. This is the FC-side
half of the wasmos admission integration (see wasmos
`docs/adr/0002-fc-admission-integration.md` for the full substrate
contract).

## What this crate does

On each `admit(request)` call from the wasmos runtime:

1. Loads the operator-configured trust store (via imported
   `fortunecookie:admission-config`).
2. Resolves the workload token bytes by digest (via imported
   `host:artifact-fetch`).
3. Runs `fc_verify::Verifier::verify` against the trust store —
   Phase 1–5 of FC-0005 (framing, chain, canonical parse, timing,
   trust filter, graph construction).
4. Reads `verification.manifest.static_grants` (per FC-0025) as
   the authoritative grant set. Cookies without `static_grants`
   are rejected because fc-admission cannot execute `authorize`
   components from a guest context.
5. Projects the static grants into
   `wasmos:admission/decision::allow(list<capability>)`.

fc-verify itself does not change. This crate is a thin adapter:
load config, fetch bytes, run verify plumbing, read
`static_grants`, project.

## Build

Excluded from the runtime workspace (see `runtime/Cargo.toml`
`[workspace]` `exclude`). Builds only for `wasm32-unknown-unknown`
via `cargo component`:

```sh
cd runtime/crates/fc-admission-component
cargo component build --release
```

Produces `target/wasm32-unknown-unknown/release/fc_admission_component.wasm`.

## Distribution

The produced wasm is redistributed as a plain Rust crate via
the sibling [`fc-admission-wasm`](../fc-admission-wasm/) — a
downstream host consumes the component with
`cargo add fc-admission-wasm` instead of cloning FC and running
`cargo component build`. See that crate's README for the
`WASM: &[u8]` + `SHA256_HEX: &str` public surface and the
`regenerate.sh` script that keeps its `dist/fc_admission.wasm`
in step with source changes here.

## WIT worlds

Vendored under `wit/deps/`:

- `wasmos:admission@0.1.0` — the exported control contract.
- `wasmos:runtime@0.1.0` — the `capability` shape referenced by
  the admission decision.
- `host:artifact-fetch@0.1.0` — digest → bytes resolver (wasmos
  host-side).
- `fortunecookie:admission-config@0.1.0` — trust config handoff
  the wasmos runtime satisfies at instantiation time.
- `tegmentum:common@0.1.0` — shared error / id types.

WIT deps are vendored (not symlinked) because this crate builds
standalone via `cargo component`, not through the workspace's
`wit-deps-link` bootstrap.

## Reference

- Substrate contract: wasmos `docs/adr/0002-fc-admission-integration.md`.
- Cross-repo composition note: `spec/notes/wasmos-integration.md`.
- Load-bearing FC RFCs: FC-0002 (artifact format), FC-0006
  (signature / evidence), FC-0007 (delegation), FC-0025 (static
  grants).
