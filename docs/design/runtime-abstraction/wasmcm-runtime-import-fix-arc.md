# Wasmcm-runtime type-only instance import-fix arc — roadmap §A2 (2026-09-26)

**Scope:** `roadmap-post-second-adapter.md` §A2. One-slice arc.
Upstream `wasmcm-runtime::Runtime::validate_ref_imports` +
`import_satisfactions` walk gain an auto-skip for
`ExternType::Instance(idx)` whose instance-type declares zero
function exports — same identity-only shape the pre-existing
`ExternType::Type(_)` arm already accepts. Downstream cross-check
removes wamr-cm's stub-HostCallback synthesis loop.

**Rationale:** wasmtime's CM layer auto-satisfies type-only
instance imports (WIT interfaces whose body carries only records,
aliases, and abstract resource-type stubs — zero function
exports). wamr-cm previously required a caller-supplied
HostCallback for every declared import, forcing
`build_wasmcm_import_map` to synthesize `num_funcs = 0` stub
HostCallbacks whose dispatch bodies `unreachable!` because the
component cannot call an interface with zero function exports.
This drift landed as friction-ledger-adjacent divergence during
the 2026-09-26 vtpm-wasm smoke on wamr-cm — libtpms's
`tpm-ephemeral.component.wasm` imports `tegmentum:tpm/types@0.1.0`
(a type-only interface).

The stub-synth compensation belongs in the runtime, not in every
adapter: any FUTURE non-wasmtime adapter would need the same
workaround. The pattern "instance-typed import with zero function
exports is architecturally equivalent to an `ExternType::Type`
identity-only import" applies uniformly, so wasmcm-runtime — the
portable CM layer both adapters share — is where the auto-skip
belongs.

## Slices

- **Slice 0 (this doc)** — plan + rationale.
- **Slice 1 (this arc's only code slice)** — upstream fix +
  downstream cross-check + regression tests, all in one commit.

## Code changes

### Upstream (`wasm-cm/crates/wasmcm-runtime/`)

1. **`src/type_resolve.rs`** — new `pub(crate) fn
   resolve_instance_type_func_count(&Component, TypeIdx) ->
   Option<usize>`. Walks an instance-type body's decls counting
   `Export { ty: ComponentTypeExtern::Func(_), .. }` entries.
   Returns `None` for non-instance TypeDefs so callers fall back to
   the general UnsatisfiedImport path.

2. **`src/import_validation.rs`** — extend the `None` arm at
   `validate_ref_imports:80` (the existing `ExternType::Type(_)`
   auto-skip) to also accept a missing entry for
   `ExternType::Instance(idx)` where the func count is `Some(0)`.

3. **`src/runtime_impl.rs`** — extend the analogous `None =>
   match &imp.ty` block in the `import_satisfactions` walk to
   record an `ImportSource::Type(idx)` diary entry for the
   type-only instance case. Reuses the existing `ImportSource::Type`
   variant (identity-only intent matches); avoids introducing a
   dedicated `TypeOnlyInstance` variant that would require
   downstream `#[allow(dead_code)]` variants across every
   introspection call site.

4. **`src/lib.rs`** — re-export the new helper.

5. **`src/tests.rs`** — five new unit tests:
   - `resolve_instance_type_func_count_returns_zero_for_type_only_body`
   - `resolve_instance_type_func_count_counts_only_func_exports`
   - `resolve_instance_type_func_count_returns_none_for_non_instance`
   - `validate_ref_imports_skips_missing_entry_for_type_only_instance`
   - `validate_ref_imports_still_rejects_missing_entry_for_func_carrying_instance`
     (adversarial companion — a func-carrying instance import must
     still fail with UnsatisfiedImport when the caller omits it)

### Downstream cross-check (`runtime/wamr-cm/src/sdk.rs`)

Delete the second-pass stub-synth loop at the end of
`build_wasmcm_import_map` (~35 lines removed). Type-only interfaces
now fall through the first pass and remain absent from the map;
the runtime accepts the omission per the upstream auto-skip.

The route-through-`instantiate_with_imports`-when-component-has-
any-imports branch in `Cmd::Instantiate` stays in place — it is
still correct (the empty-bag path routes through
`RuntimeInstance::instantiate` which does not go through
`validate_ref_imports`), and simplifying it further would need
tests re-verifying the whole compile→instantiate→call chain. Punted
to a follow-on if it ever surfaces friction.

## Verification

- `cargo test -p wasmcm-runtime --lib` → 130/130 pass (5 new +
  125 pre-existing).
- `cargo test -p wasmos-runtime-wamr-cm --features wamr-cm-sdk
  --lib` → 14/14 pass (unchanged from pre-arc).

## Not in scope

- The wasi-on-wamr-cm arc (§A1a/A1b) — orthogonal; A2 removes ONE
  reason a component might hit `MissingImport` at instantiate time,
  but the wasi:* imports remain unresolved without §A1.
- The Slice 4 wamr-cm-vs-wasmtime differential re-run — the
  differential's ignored tracks (per the second-adapter arc's
  friction-ledger surface) are independent of the type-only skip.
- A public API change — `resolve_instance_type_func_count` is
  `pub(crate)`; no crate-external surface moves.

## Cross-references

- Post-second-adapter roadmap: `roadmap-post-second-adapter.md` §A2
- Second-adapter arc (Path A): `second-adapter-arc.md`
- ADR-0034 (adapter capability taxonomy): `docs/adr/ADR-0034-adapter-capability-taxonomy.md`
