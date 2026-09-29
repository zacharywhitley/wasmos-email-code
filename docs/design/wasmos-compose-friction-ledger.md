# wasmos-compose friction ledger

Cross-session collection of known defects, workarounds, and follow-on
work for `crates/wasmos-compose/`. Each entry names a concrete symptom
and, when known, the root cause + a reproducer.

Format mirrors `docs/design/database-api/friction-ledger.md` and
`docs/design/wasmos-api-redesign/ledger.md`.

---

## F1 — Pass-4 cross-consumer WASI resource-identity mismatch

**Status:** OPEN 2026-09-29. Root-caused during the s3-wasm consolidation
follow-on §2.6 scaffold work. Fix plan drafted at
[wasmos-compose-f1-fix-plan.md](wasmos-compose-f1-fix-plan.md) — 6-slice
arc, 4-6 working days; not yet started. A diagnostic caller can catch
it via error-message inspection (see workaround below).

**Reproducer**

`crates/wasmos-s3-host/src/main.rs` — the s3-wasm + aws-sigv4-wasm
scaffold from `docs/design/s3-wasm-consolidation-followup.md` §2.6.
Build both wasm components first:

```bash
(cd s3-wasm && cargo component build --release --target wasm32-wasip2)
(cd aws-sigv4-wasm && cargo component build --release --target wasm32-wasip2)
cargo run -p wasmos-s3-host --release
```

Symptom in the scaffold's output:

```
Error { code: EmitCompositionFailed, message:
  "native_v2 pass-4 wrapper failed wasmparser validation (slice 2b):
  type mismatch for import `wasi:cli/stdin@0.2.6`
  type mismatch in instance export `input-stream`
  resource types are not the same
  (ResourceId { globally_unique_id: 2, contextually_unique_id: 6 } vs.
   ResourceId { globally_unique_id: 2, contextually_unique_id: 18 })" }
```

**Same-globally-unique-id divergence.** `globally_unique_id: 2` on both
sides — wasmparser agrees the two references point at the same
originating resource (`wasi:io/streams.input-stream`). The
`contextually_unique_id`s diverge (6 vs 18): the alias chains that
reach that resource from each consumer's `wasi:cli/stdin.input-stream`
declaration collapse into different local scope IDs, and pass-4's
outer-wrapper reencoder does not re-canonicalize them.

**Why Slice-11 adapter-synthesis doesn't catch it**

`crates/wasmos-compose/src/adapter_synth.rs::detect_conflicts` walks a
single consumer's world and flags a `use X.T` where `X` is *also*
imported by the same world. Both s3-wasm and aws-sigv4-wasm return
zero conflicts under that detection (verified by inline debug in the
`§2.6` investigation — see the followup doc). The failure is an
**emergent property of merging two consumers**, not an intrinsic
property of either. Neither consumer's world alone produces invalid
bytes; wasmparser only rejects the composed output after pass-4
lifts both `wasi:cli/stdin@0.2.6` imports into the outer wrapper.

**Environmental context worth naming**

- Both consumers declared different WASI versions in their `world.wit`
  files (s3-wasm at 0.2.3, aws-sigv4-wasm at 0.2.8), yet both produced
  `.wasm` blobs that import `wasi:cli/*@0.2.6` — the `wit-bindgen-rt`
  0.44 adapter shim rewrites the declared world's WASI version onto
  its bundled `@0.2.6` adapter regardless of the world's declaration.
  Verified with `strings target/wasm32-wasip2/release/*.wasm | grep
  ty-wasi:cli`.
- The bundled adapter blobs in `crates/wasmos-compose/src/adapter_blobs.rs`
  cover `wasi:cli/stdin@0.2.3` (via `cli-stdio`), not `@0.2.6`. Even
  if the detector fired, the bundled-blob path would miss.

**What a fix touches** (best guess as of this filing — not verified)

1. `crates/wasmos-compose/src/adapter_synth.rs::detect_conflicts`:
   grow a "cross-consumer emergent conflict" pass that inspects the
   pass-4 wrapper's *merged* outer-import set, not just each
   consumer's own world. Detection input becomes
   `Vec<(consumer_id, ComponentImports)>`; output flags tuples where
   two consumers import a resource-carrying interface (`Y`) whose
   type refs reach the same globally-unique resource in `X` via
   different aliasing chains.
2. Bundled adapter blobs need version parametrization — either
   generate `cli-stdio@0.2.3` + `cli-stdio@0.2.6` variants at build
   time from a shared WIT template, or teach the runtime-synthesis
   path (`crates/wasmos-compose/src/adapter_synth_runtime.rs`) to
   emit at arbitrary WASI versions.
3. `crates/wasmos-compose/src/native.rs::emit_outer_import_wrapper_component`
   reencoder path needs to canonicalize alias chains across
   consumer boundaries when it lifts the same-name outer import
   from multiple sources — right now each source's reencoded
   `wasi:cli/stdin` carries its own local aliasing to
   `wasi:io/streams.input-stream`, and merging them produces the
   `contextually_unique_id` divergence wasmparser rejects.

**Workaround for callers today**

Catch the specific error shape and either fall back to a
different wiring (single-consumer + host-imports for the missing
interface, no compose) or degrade gracefully. Example — see
`crates/wasmos-s3-host/src/main.rs`:

```rust
let composed = match compose(&plan, &blobs) {
    Ok(c) => c,
    Err(e) => {
        let msg = format!("{e:?}");
        if msg.contains("wasi:cli") && msg.contains("resource types are not the same") {
            /* known F1; degrade */
        } else {
            bail!("wasmos-compose: {msg}");
        }
    }
};
```

**Not to try again unless the fix is landing**

- **Point s3-wasm's WIT world at 0.2.6 to match the adapter shim** —
  doesn't help. Both consumers already load the 0.2.6-shim'd import;
  the problem is not version drift between declaration and adapter,
  it's alias-chain divergence across independently-emitted consumers.
- **Merge s3-wasm + aws-sigv4-wasm into a single crate** — sidesteps
  compose but breaks the ADR-0030 composition boundary. Reject.
- **Shell out to `wac plug`** — untested; if wac's outer-wrapper
  emitter handles the alias-chain canonicalization pass wasmos-compose
  is missing, this could be a stopgap. Adds a shell dependency that
  §2.4's comment in `s3-wasm/wit/world.wit` explicitly moved away
  from per ADR-0030. Only consider for a scaffold verifying a real
  workload; not a lasting fix.

**References**

- `docs/design/s3-wasm-consolidation-followup.md` §2.6
- `crates/wasmos-compose/src/adapter_synth.rs` — Slice-11's
  within-consumer conflict detection
- `crates/wasmos-compose/src/native.rs:3300-3370` — the wasmparser
  guard that surfaces this class of failure
- `crates/wasmos-compose/src/adapter_blobs.rs` — bundled 0.2.3
  adapter roster
