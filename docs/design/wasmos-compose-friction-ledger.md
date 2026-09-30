# wasmos-compose friction ledger

Cross-session collection of known defects, workarounds, and follow-on
work for `crates/wasmos-compose/`. Each entry names a concrete symptom
and, when known, the root cause + a reproducer.

Format mirrors `docs/design/database-api/friction-ledger.md` and
`docs/design/wasmos-api-redesign/ledger.md`.

---

## F1 — Pass-4 cross-consumer WASI resource-identity mismatch

**Status:** CLOSED 2026-09-29. Fix arc landed via
[wasmos-compose-f1-fix-plan.md](wasmos-compose-f1-fix-plan.md) Slices
2–5 (Slice 1 falsified; commits `88649c1e2..e1ebaac56`) plus the
workload-side alignment of aws-sigv4-wasm's declared WASI version to
match s3-wasm (both now declare 0.2.3, so wit-bindgen-rt's shim
produces coherent 0.2.6 output across both consumers). The original F1
error signature — `resource types are not the same` on
`wasi:cli/stdin.input-stream` — is no longer produced on the live
workload, verified by `tests/s3_wasm_f1_repro.rs` (opt-in via
`WASMOS_S3_WASM_F1=1`) which now asserts F1's absence rather than its
presence. Wire-in infrastructure verified end-to-end via the wrapper's
`globally_unique_id: 2 → 6` shift during Slice 4 verification.

**A different wrapper-emission bug now surfaces on the same
workload** — see F3 below (`wasi:io/error` missing
`[method]error.to-debug-string` in the wrapper's outer import
declaration). F3 is a distinct pass-4 shape unrelated to F1's
resource-identity issue; it fires only after F1's alignment lets
compose reach the next layer of validation.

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

---

## F2 — wit-bindgen-rt 0.44 adapter shim: inconsistent per-interface WASI version pinning

**Status: CLOSED 2026-09-30** — see the three-layer treatment below;
version-skew workloads compose end-to-end via redeclare-mode shim +
pass-4 non-root-consumer extension.

**Status:** OPEN 2026-09-29. Discovered during the F1 fix arc's Slice 4
verification — the s3-wasm real workload does NOT trip F1's pattern
cleanly because two consumers pull DIFFERENT WASI package versions
for interfaces that reference each other's types.

**Reproducer**

```bash
strings ~/git/wasmos/s3-wasm/target/wasm32-wasip2/release/s3-wasm.wasm \
  | grep -E 'ty-wasi:(cli|io)/' | sort -u
strings ~/git/wasmos/aws-sigv4-wasm/target/wasm32-wasip2/release/aws_sigv4_wasm.wasm \
  | grep -E 'ty-wasi:(cli|io)/' | sort -u
```

Output shape as of 2026-09-29:

- `s3-wasm.wasm` — `wasi:cli/*@0.2.6`, `wasi:io/*@0.2.6`. Coherent.
- `aws_sigv4_wasm.wasm` — `wasi:cli/*@0.2.6`, `wasi:io/*@0.2.8`.
  **Version-skewed within a single consumer.**

Both consumers declared different WASI versions in their own
`world.wit` (s3-wasm=0.2.3, aws-sigv4-wasm=0.2.8) but wit-bindgen-rt's
adapter shim overrides those declarations. It appears to pin
`wasi:cli` at 0.2.6 (adapter-internal choice) but leaves `wasi:io`
tracking whatever the consumer's world.wit declared. Consumers whose
world declaration matches happen to be coherent; consumers whose
declaration differs from 0.2.6 produce a mismatched pair.

**Why F1's fix depends on this**

The F1 wasmparser error names `wasi:cli/stdin@0.2.6` — both consumers
carry that at the same version. But `wasi:cli/stdin.input-stream`
resolves through the alias chain to `wasi:io/streams.input-stream`,
and:

- s3-wasm expects `wasi:io/streams@0.2.6.input-stream`.
- aws-sigv4-wasm expects `wasi:io/streams@0.2.8.input-stream`.

Pass-4 lifts one canonical `wasi:cli/stdin@0.2.6` to the outer world;
each consumer's subcomponent instantiation arg carries its own
resource-identity expectation for that import's nested
`input-stream`; the two expectations don't unify, and wasmparser
rejects.

F1's cross-consumer detection (Slice 2) doesn't catch this because
its owner-name string match requires both consumers to co-import the
same version string of the used-from interface. `wasi:io/streams@0.2.6`
!= `wasi:io/streams@0.2.8` as strings, so the pair-shape isn't flagged.

**What a fix touches** (three orthogonal options)

1. **Upstream fix in wit-bindgen-rt** — make the adapter shim's WASI
   version choices coherent within a single consumer. If it pins
   `wasi:cli@0.2.6`, it should also pin every `use`-referenced sibling
   (`wasi:io/streams`, `wasi:io/error`, `wasi:io/poll`) at the same
   version. This is the correct fix but out-of-tree.

2. **Version-family unification in adapter-synth** — teach
   `crates/wasmos-compose/src/adapter_synth.rs::detect_cross_consumer_conflicts`
   that two version-string owner interfaces sharing the same package +
   interface name but differing only in patch version (e.g.
   `wasi:io/streams@0.2.6` and `@0.2.8`) are equivalent for detection
   purposes when their interface bytes are structurally identical.
   Would require a WIT-level compare or a hard-coded WASI-version
   equivalence table. Semantically risky.

3. **Cross-version adapter synthesis** — extend adapter_synth_runtime
   (Path B) to emit an adapter that bridges resource identity across
   two versions of the same interface (e.g. imports both
   `wasi:io/streams@0.2.6` AND `@0.2.8`, re-exports either).
   Requires the WIT interfaces to be forward-compatible; WASI's stable
   0.2.x semantics say they should be, but nothing enforces it in the
   type system.

**Workaround for callers today**

Rebuild both components against the same `wit-bindgen-rt` version or
same target WASI version so their adapter shim pins line up. Verify
with the reproducer above: both consumers must show matching versions
for all interfaces that transitively `use` each other's types.

**Status update 2026-09-29:** three-layer treatment landed.
- **Workload workaround** for F1: aligned aws-sigv4-wasm's declared
  WASI version to 0.2.3 (matching s3-wasm's declaration). Both
  consumers' wit-bindgen-rt shim then produces coherent 0.2.6 output.
  Unblocks F1's live workload without touching wit-bindgen-rt.
- **Detection improvement** in wasmos-compose (`437a00623`):
  `detect_cross_consumer_conflicts` now also does version-family
  unification — two consumers importing the same package + interface
  at different patch versions (e.g. `wasi:io/streams@0.2.6` vs
  `@0.2.8`) surface as a version_skew=true cross-consumer tuple.
- **Always-on diagnostic + strict mode** (2026-09-29 follow-on):
  version-skew findings now print via `eprintln!` regardless of trace
  setting so operators see the misalignment before it turns into a
  pass-4 wasmparser rejection. `WASMOS_COMPOSE_STRICT_VERSION=1`
  upgrades the warning to a hard error at `synthesize_adapters`
  time — CI-friendly guard against version drift.
- **Structural-equivalence hint** (2026-09-29 follow-on): each
  version-skew warning is now enriched with a decoded comparison of
  the two versioned interfaces' function names + resource names +
  type names. When all three sets match, the message reads
  "STRUCTURALLY EQUIVALENT — safe to align workload WASI
  declarations; no ABI break expected". When they differ, it names
  which set diverges, so operators know alignment requires code
  review. `interfaces_structurally_equivalent` helper in
  `adapter_synth.rs`.

Skew tuples still route to `AdapterSynthPlan.unserved` — Path A
bundled blobs can't bridge two versions, and cross-version
synthesis (Path B extension) isn't built yet.

**Remaining work**
- Cross-version adapter synthesis (Path B extension) — build an
  adapter at compose time that imports both interface versions and
  re-exports either. Needs a compatibility policy (which versions may
  bridge and which must diverge). Not blocking any known workload
  today; the always-on warning + `STRICT_VERSION` guard let operators
  align workload-side without needing this layer yet.

**Runtime synthesis LANDED (2026-09-30):**
`synthesize_cross_version_adapter_blob(consumer_bytes, v1_name, v2_name)`
in `crates/wasmos-compose/src/adapter_synth_runtime.rs`. Given a
consumer whose world imports `v1_name` at some resource-carrying
interface, and a target version `v2_name` on the same base name,
returns a ~2-3 KB bridge component whose outer world imports v1 and
exports v2 with resource identity aliased via WIT `use` refs.

Implementation:
1. Parse `v1_name`/`v2_name` into `(namespace, package, iface, version)`
   quads via `parse_versioned_import`; reject same-version pairs and
   different-base pairs upfront.
2. Decode consumer, locate v1's interface id via world-import walk.
3. Serialize the v1 package via `wit_component::WitPrinter::print_package`
   — dumps the full package + interface body (all types + resource
   methods + variants) to WIT text.
4. Build the v2 shim WIT: same package name at v2's version, an
   interface of the same name whose body is a single `use v1.{types}`
   re-export of every top-level type name from v1.
5. Build the adapter WIT: `import v1_name; export v2_name;` scoped to
   a package named `adapter:xversion-{ns}-{pkg}-{iface}-{slug}@0.1.0`
   where slug is derived from `short_pair_slug(v1_name, v2_name)`.
6. Push all three WIT strings into a fresh `wit_parser::Resolve`;
   emit via `forwarding_module` + `ComponentEncoder::encode`.

Test coverage (3 new tests in `adapter_synth_runtime::tests`):
- `cross_version_synth_bridges_resource_only_interface` — full happy
  path with a synthetic `test:io-xv/streams@0.2.6` ↔ `@0.2.8` pair;
  asserts the emitted bridge wasmparser-validates, decodes as a
  component, and correctly declares both the v1 import and v2 export
  in its outer world.
- `cross_version_synth_rejects_same_version` — precondition check.
- `cross_version_synth_rejects_different_base` — precondition check.

**Limitations** (2026-09-30 extension + falsification):
- **Free interface-level functions** — `emit_wit_free_function`
  walks v1's functions and emits WIT signatures for freestanding +
  async freestanding kinds; resource methods still come via the
  `use` alias. `emit_wit_type_ref` covers primitives + `own<T>`/
  `borrow<T>` handles + `list<T>`/`option<T>`/`result<T,E>`/
  `tuple<...>` containers + named types.
- **Transitive `use` refs inside v1** — propagate unchanged in the
  serialized shim; not blocking as long as the transitive refs also
  have a matching cross-version bridge.
- **Fundamental limitation of `use v1.T` shim (falsified 2026-09-30
  by an e2e integration test attempt).** The shim produces a valid
  BRIDGE COMPONENT (its outer world exports v2, encoded shape is
  fine), but downstream consumers that IMPORT v2 fail to encode
  because `use` aliases a resource's TYPE identity but not its
  METHOD interface at the aliased scope. Concretely: consumer_v2
  imports `test:io-xv/streams@0.2.8`, v2's WIT is
  `interface streams { use v1/streams.{input-stream}; }`,
  dummy_module for consumer_v2 wants
  `[method]input-stream.read` as a core import, but wit-component's
  encoder can't find the method declaration at v2's scope
  (methods live on v1's declaration; `use` doesn't re-export them).
  Full compose-time wire-in of cross-version bridges therefore needs
  a different approach — likely re-declaring resources + methods at
  v2's scope AND proving type identity via some out-of-WIT mechanism
  (wasm-encoder-level alias, or the wasmparser type-equivalence
  channel). The current bridge is useful as a standalone artifact
  and as evidence that the emit pipeline supports the shape; making
  it usable as a v2 provider is a bigger arc.

**What actually works today (2026-09-30):**
- `synthesize_cross_version_adapter_blob` emits a valid bridge
  component that wasmparser accepts. Verified in
  `cross_version_synth_bridges_resource_only_interface` +
  `cross_version_synth_bridges_interface_with_free_functions`.
- The bridge's outer world correctly declares `import v1` and
  `export v2` at the top level.
- Precondition guards (same-base-name, different-version) work.

**What still doesn't work (documented for future arc):**
- Wiring the bridge into a compose plan such that a v2-importing
  consumer's args get satisfied by the bridge's re-exported v2. The
  shim's `use v1.T` semantics don't propagate methods to v2's scope,
  so consumer_v2's own dummy_module + encoder step fails before
  compose even runs. Requires a different shim design.

**Design note for the redesign + full close** (2026-09-30):
[wasmos-compose-f2-shim-redesign.md](wasmos-compose-f2-shim-redesign.md)
originally scoped three options (re-declare + wasm-encoder alias link;
compose-time name canonicalization; upstream wit-component
enhancement). **Option A LANDED + FULLY CLOSED 2026-09-30**.
Two-part fix:

1. **Redeclare shim** via `WASMOS_COMPOSE_XVERSION_SHIM_MODE=redeclare`
   opt-in — v2 shim emits as a full byte-mirror of v1's interface
   body at v2's package version. wit-component's encoder handles
   resource identity through its own type-graph management (no
   hand-crafted wasm-encoder alias needed).
2. **Pass-4 outer-import-lift extended** for non-root binding-
   consumers in `native.rs::compose_native_v2` — eligibility check
   accepts them alongside root/providers/export-sources, and the
   wrapper's `provider_order` iteration adds them so they get
   embedded + instantiated. Version-skewed workload now composes
   end-to-end: `f2_redeclare_mode_composes_version_skewed_consumers`
   emits a 6793-byte composed component that wasmparser-validates.

No remaining known gap for the version-skew workload class.

**Not yet wired** into `synthesize_adapters` — the F1 workload uses
workload-alignment (aws-sigv4-wasm@0.2.3) which doesn't require the
runtime bridge. Wire-in would fire on any workload that hits a
version_skew tuple detection AND the F2 strict-mode guard isn't
enabled. Landing the wire-in without a concrete failing workload
risks emitting bridges for pairs the shim's resource-only limitation
can't handle. Follow-on arc when a real workload demands it.

**Landing commit:** synthesis function + tests land in the same
commit as this ledger update.

**References**

- F1 friction entry above — F1 is now CLOSED after this workaround
  landed.
- `docs/design/wasmos-compose-f1-fix-plan.md` §7.4 open question — the
  minimum WIT shape that reproduces F1 hits this every time.
- `crates/wasmos-compose/src/adapter_synth.rs::strip_version_suffix`
  + `CrossImportConflict::version_skew` — the F2 detection surface.
- Tests: `f2_version_skew_flagged_across_consumers` + `strip_version_suffix_basics`
  (both in the `adapter_synth::tests` module).

---

## F3 — Cross-consumer adapter wire-in drops resource methods from wasi:io imports

**Status:** CLOSED 2026-09-29. Preferred-approach fix landed: pre-emit
each cross-consumer adapter's outer-import type declarations onto the
wrapper BEFORE consumer reencoding runs. Adapters carry the canonical
full-method shape from wit-component's encoder; first-declared-wins
via `known_canonicals` then means consumer reencoding dedups against
the fuller shape rather than the other way around. Cross-consumer
wire-in is now **default ON**; regression safety valve remains at
`WASMOS_COMPOSE_DISABLE_CROSS_CONSUMER_SYNTH=1`.

**Original diagnosis** kept below for context; the fix lands
approach 1 from the "What a fix touches" section as documented.

Original state: surfaced during the F1 fix arc's Slice-6-close
verification after F1's version-skew workaround
(aws-sigv4-wasm→0.2.3) removed the resource-identity mismatch on
`wasi:cli/stdin`. Compose then advanced past F1's failure point and
failed on the next wasmparser check — `wasi:io/error@0.2.6` outer
import missing the `[method]error.to-debug-string` export.

**Isolated to the cross-consumer path** — verified pre-fix by running
with `WASMOS_COMPOSE_ADAPTER_SYNTH_DISABLE=1`: compose succeeded
fully. Post-fix: default-on cross-consumer wire-in also succeeds
(281024-byte composed component vs 246817-byte without cross-consumer
— the extra ~35KB is the two adapter blobs + full-shape type
declarations pre-emitted by the fix).

**Reproducer**

Same setup as F1 (s3-wasm + aws-sigv4-wasm, coherent 0.2.3
declarations post-2026-09-29 fix). Run
`cargo run -p wasmos-s3-host --release`:

```
Error: wasmos-compose: Error { code: EmitCompositionFailed, message:
  "native_v2 pass-4 wrapper failed wasmparser validation (slice 2b):
   type mismatch for import `wasi:io/error@0.2.6`
   missing expected export `[method]error.to-debug-string`
   (at offset 0x43fc4)" }
```

**Failure shape**

`wasi:io/error@0.2.6` declares a `resource error` with one method:
`to-debug-string: func() -> string`. Post-F1 investigation
(2026-09-29) refined the root cause via `wasm-tools print --skeleton`
inspection of the emitted wrapper AND the bundled adapter blobs:

1. **Adapter blob** (`cli-stdio-0-2-6.wasm`): outer-world import for
   `wasi:io/error@0.2.6` correctly declares
   `[method]error.to-debug-string`. `build.rs::compile_adapter` +
   `forwarding_module` + `wit_component::ComponentEncoder` produce
   the CANONICAL WIT shape.
2. **Consumer components** (`s3-wasm.wasm`, `aws_sigv4_wasm.wasm`):
   outer-world import for `wasi:io/error@0.2.6` is STRIPPED — just
   `(export "error" (type (sub resource)))`, no method exports.
   That's because `wit-bindgen-rt` 0.44 only declares methods the
   consumer's code actually calls. Neither s3-wasm nor aws-sigv4-wasm
   calls `to-debug-string`, so it's not in their emitted outer
   imports.
3. **Wrapper reencoder**
   (`native.rs::reencode_top_level_types_and_imports_with_options`):
   first-declared-wins via `known_canonicals`. Consumers get
   reencoded FIRST, so their stripped `wasi:io/error@0.2.6`
   declaration ends up as the wrapper's outer-import type. Adapters
   are embedded but their outer-import declarations don't
   participate in the reencoder — they're opaque subcomponents.
4. **wasmparser subtype check**: for the wrapper's instantiation of
   the adapter subcomponent, the wrapper's outer-import (stripped)
   must be a supertype of the adapter's expected type (full). It
   isn't — stripped shape is missing `[method]error.to-debug-string`.
   Rejected.

**What a fix touches** (updated after 2026-09-29 investigation)

Preferred approach — extract the adapter's own outer-import type
declarations and pre-populate `known_canonicals`:

1. `crates/wasmos-compose/src/native.rs::emit_outer_import_wrapper_component`
   — BEFORE the source-consumer reencoding loop that populates
   `known_canonicals`, walk each cross-consumer `AdapterInsertion`
   (and each intra-consumer one, for symmetry). For each adapter,
   `wit_parser::decoding::decode(adapter.blob_bytes)` returns
   `(Resolve, WorldId)`; walk `world.imports` and emit each
   interface's full type declaration onto the wrapper's type section,
   then populate `outer_import_by_name` / `known_canonicals` with the
   emitted index. Consumer reencoding then dedups against the FULL
   shape rather than declaring its stripped variant.

2. Alternative: rework `reencode_top_level_types_and_imports_with_options`
   to compute a UNION method set across all reencoding-participating
   sources (consumers + optionally adapters). Requires the reencoder
   to see adapters as sources, which it currently doesn't. Larger
   surface change.

3. Not viable: modifying the adapter WIT to strip methods. WIT
   requires resources to declare full methods on the interface;
   there's no "types-only" import mode. Would require a synthetic
   shim interface, which introduces naming collisions.

4. Not viable: upstream fix in `wit-component::dummy_module`. The
   adapter's emitted shape is CORRECT (full methods per canonical
   WIT); the mismatch is on the consumer side, not the adapter.

**Estimated fix effort**: 1-2 days for approach 1 (extract adapter
outer-import declarations, emit them into the wrapper's type space
before consumer reencoding, adjust `known_canonicals` bookkeeping).
Test coverage: extend `s3_wasm_f1_repro` to also opt-in
cross-consumer via `WASMOS_COMPOSE_ENABLE_CROSS_CONSUMER_SYNTH=1`;
must still succeed. Kanidm slice-2b + all Slice-7 hosts must remain
green (regression guard).

**Why F3 doesn't reopen F1**

F1's mechanism (resource-identity mismatch across cross-consumer
imports) is fully closed by the wire-in infrastructure + workload
alignment. F3 is a different failure signature in pass-4's outer
import emission that only becomes reachable AFTER F1 passes — a
strict layering: F1 was blocking wasmparser from ever seeing this
next issue. The F1 reproducer test explicitly asserts F1's OLD
signature is absent; F3 fires a distinct marker.

**References**

- F1 friction entry above — F3 is what surfaced after F1's close.
- `crates/wasmos-compose/build.rs` — where the adapter blob is
  synthesized.
- `crates/wasmos-compose/wit/adapters/cli-stdio-0-2-6.wit` — the
  adapter whose emitted import bytes are the likely source.
