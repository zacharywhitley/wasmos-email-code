# Upstream proposal: two compose-core changes to eliminate the composed-app adapter layer

## Summary

`wasmos-httpd`'s `demos/composed-app` currently ships a per-leaf adapter cdylib and a two-stage build script (`wac plug` per leaf, then `wasmos compose`) to wire three real `wasi:http/proxy` components behind one router. Both scaffolds exist to work around limitations in `libs/compose-core`. Investigation shows that one small, self-contained change to `ImportBinding` and its emitter (Improvement #1, ~60 LoC) is sufficient to delete the entire `demos/composed-app/adapters/` tree and collapse the build script to a single `wasmos compose` invocation. Improvement #2 (chained composition, ~200 LoC) is a larger refactor that would generalise the pattern for future demos where the "adapter in the middle" does non-trivial work; it is *not* required to unblock `composed-app` and can land later as a separate PR.

Neither change requires modifications to `wac-graph` or `wac-types`. The `wac_types::SubtypeChecker` already treats interfaces as *structurally* subtypeable (only the fully qualified interface *name* is different between socket import and plug export — the underlying `InterfaceId`s and resource identities are still compared by structure and name, not by fully-qualified path). The blocker is entirely in `emit.rs`'s name-based export→import matching loop.

---

## Improvement #1 — `binding.rename` (or, equivalently: make `ImportBinding` fields authoritative)

### Current code paths

- **`ImportBinding` struct.** `libs/compose-core/src/types.rs:205-212`. Four fields today (`consumer_id`, `import_name`, `provider_id`, `export_name`) — but per the `composed-app` README the `import_name` / `export_name` fields "document" wiring, they do not *drive* it.

- **The wiring loop (wac-graph path).** `libs/compose-core/src/emit.rs:524-585` inside `compose_with_wac_graph`. For each `(plug_component_id, plug_pkg_id)`:
  ```
  for (name, plug_ty_id) in &graph.types()[plug_ty].exports {
      let matching_import = graph.types()[socket_ty]
          .imports
          .get(name)                                   // exact-name lookup
          .or_else(|| socket_imports.iter()
              .find(|(n, _)| are_semver_compatible(name, n)))  // semver fallback
      if let Some((socket_name, socket_ty_id)) = matching_import {
          if checker.is_subtype(*plug_ty_id, graph.types(),
                                *socket_ty_id, graph.types()).is_ok() { ... }
      }
  }
  ```
  Note that `binding.import_name` / `binding.export_name` are never consulted here — the plan's bindings are pure documentation for this pass. All that determines wiring is the *interface name* on the export side matching (or being semver-compatible with) an import name on the socket side.

- **The wac CLI subprocess path.** `libs/compose-core/src/emit.rs:300-388` invokes `wac plug socket.wasm --plug plug1.wasm ...`. The `wac` CLI has no rename primitive — it can only auto-match by interface name.

- **The subtype checker.** `wac-types-0.10.0/src/checker.rs:263-271`:
  ```
  fn interface(&mut self, a: InterfaceId, at: &Types, b: InterfaceId, bt: &Types) -> Result<()> {
      if a == b { return Ok(()); }
      let a = &at[a]; let b = &bt[b];
      self.instance_exports(&a.exports, at, &b.exports, bt)
  }
  ```
  This is **structural** — the interface's fully qualified name is never compared. Two interfaces with different WIT package/interface names but identical exported functions (and resource references, whose identity is also name-based per `checker.rs:115-133`) will pass an `is_subtype` check between them today. **This is the crucial finding — no `wac-graph` change is needed.**

### Proposed change (patch-shape, described in prose)

1. **`types.rs`: extend `ImportBinding`.** Add an optional field
   ```
   #[serde(skip_serializing_if = "Option::is_none")]
   pub rename: Option<BindingRename>,
   ```
   plus a new struct `BindingRename` — for the initial patch it can be a marker: `pub struct BindingRename;` (or `struct BindingRename { note: Option<String> }` if the maintainer wants to allow prose annotation). The presence of `Some(_)` opts the binding into rename semantics, i.e. permits `binding.import_name != binding.export_name`. Absent (backward-compatible default) preserves today's semantics where the two names must match. Because `Option::is_none` is skipped from CBOR, existing plan digests are unchanged.

   Alternatively (simpler, no new type): drop the marker and make `ImportBinding` fields authoritative unconditionally — if `import_name != export_name`, run the rename-wiring pass; otherwise fall through to today's name-based auto-match. This is safe because every currently-shipping plan has `import_name == export_name` (or they wouldn't be composing today). **Recommend the explicit `rename: Option<BindingRename>` field**: it makes the intent visible in plan JSON, easy to grep for in review, and easy to reject in the wac-CLI subprocess path.

2. **`plan.rs`: extend `validate_bindings`.** Reject `rename.is_some()` when `import_name.is_empty()` or `export_name.is_empty()`. Reject bindings whose `consumer_id.is_some() && consumer_id != plan.root` when `rename.is_some()` — for now, rename bindings target the root socket only (multi-hop is Improvement #2's job).

3. **`emit.rs`: rewrite the wiring loop in `compose_with_wac_graph`** (lines 524-585). Before the auto-match pass, build:
   ```
   let rename_map: HashMap<(&str, &str), &str> = plan.bindings.iter()
       .filter(|b| b.rename.is_some())
       .map(|b| ((b.provider_id.as_str(), b.export_name.as_str()),
                 b.import_name.as_str()))
       .collect();
   ```
   Then, when iterating `plug_ty.exports`, check `rename_map.get((&plug_component_id, name))` *first*. On a hit, look up the socket import by the mapped name, run `is_subtype` (which will succeed for structurally-identical interfaces), and wire. On a miss, fall through to today's exact-name-then-semver lookup. Track "wired via rename" so a subsequent socket export loop doesn't double-alias.

4. **`emit.rs`: gate the wac-CLI subprocess path.** In `compose_with_wac_plug` (line 283), if any binding has `rename.is_some()`, skip the `wac --version` probe and go directly to `compose_with_wac_graph`. The `wac plug` CLI cannot express rename, so trying it would silently drop the rename intent.

5. **`emit.rs`: also gate the `compose_with_wrapper` fallback.** `wasm-compose` (line 733) can't express rename either. Return `EmitCompositionFailed` if a rename plan reaches the wrapper — should be unreachable given the gate above, but defensive.

6. **`compose-rdf` round-trip.** `libs/compose-rdf/src/lib.rs:437-466` (reader) and `:835-850` (writer) touch every `ImportBinding` field. Add a `comp:rename` predicate on the binding blank node — literal string `"true"` when present, absent otherwise — plus reader/writer clauses. Roughly 15 additional LoC in each direction.

### Test additions

- Unit test in `plan.rs`: `rename_binding_with_matching_names_is_valid` + `rename_binding_with_empty_names_is_rejected`.
- Unit test in `emit.rs`: build a plan with two custom test components — one exporting `wasi:http/incoming-handler` (structurally trivial: two-parameter `handle` fn), one importing `test:demo/renamed-handler` (same shape). Compose with a rename binding and assert the output validates. This requires a WIT-authored fixture pair; the simplest way is to add `wasm-tools compose --skip-validation`-generated fixtures under `libs/compose-core/tests/fixtures/rename/` (the existing `create_test_component` bytes-in-code style is too primitive to build real WIT-bearing components inline).
- Conformance vector: `conformance/vectors/rename-plan.cbor` + `.sha256.txt` so `hello-plan.cbor`-style byte-for-byte round-trip is exercised.
- Round-trip test in `compose-rdf`: `plan_with_rename_binding_roundtrips`.

### LoC estimate (refined from ~50)

- `types.rs`: ~10 LoC (field + struct + doc)
- `plan.rs`: ~15 LoC (validation)
- `emit.rs`: ~30 LoC (rename map + wiring + two-line gates in the plug/wrapper dispatch)
- `compose-rdf/lib.rs`: ~15 LoC (read + write + predicate constant)
- Docs (`COMPOSITION_INTEGRATION.md` vocabulary table): ~3 LoC
- **Total production: ~75 LoC.** Original estimate ~50 was slightly low, mostly because `compose-rdf` round-trip and the wrapper-path gates weren't in the original scope.
- Tests: ~100 LoC.

### Complication: wac-graph subtype checker — separate PR or same one?

**Same PR — no wac-graph PR needed.** The subtype checker in `wac-types-0.10.0/src/checker.rs:263-271` is already structural for interfaces. Resources are compared by name via `resolve_resource` (line 115-133). A structurally-identical interface with a different fully qualified name will pass `is_subtype` today. The only reason the composed-app case doesn't compose without adapters is that the *name-based lookup in `emit.rs`* never asks `is_subtype` to compare `plug.wasi:http/incoming-handler` against `socket.wasmos:composed-app/static-handler` — the loop skips the pair because neither exact-match nor semver-match hits. Adding the rename map makes the loop ask, and the subtype check succeeds. The "wac-graph loosening" mentioned in the round-fanout-1 notes is unnecessary; it was a misdiagnosis.

---

## Improvement #2 — Chained composition (plug→plug→socket in one PlanV1)

### Current single-pass wiring

- `libs/compose-core/src/emit.rs:157-215` `compose_internal` is single-shot: load blobs, then either return the root (single-component fast path, line 184) or delegate to `compose_with_bindings` → `compose_with_wac_plug` → `compose_with_wac_graph`. No stage/iteration primitive exists in compose-core itself.

- The `wac plug` **CLI** already does multi-pass plug→plug wiring (see the multi-paragraph rationale at `emit.rs:264-282`), but it decides "which plug satisfies which import" by *interface name only*. That's exactly why `demos/composed-app` cannot hand `wac plug` a flat list of {router, adapter-*, app-*}: three `app-*` components all export `wasi:http/incoming-handler`, and three `adapter-*` components all import it — `wac plug` has no rule to bind app-static's export to adapter-static's import specifically.

- Improvement #1 partially addresses this by letting a binding say "plug=app-static, export=wasi:http/incoming-handler → socket=adapter-static, import=wasi:http/incoming-handler". But today no binding can name a *plug* as its socket — `provider_id` selects a plug, but the socket is always `plan.root`.

### Proposed multi-pass loop

Add a `fusions` field to `PlanV1` describing named sub-compositions that run *before* the top-level composition. Each fusion behaves like a mini-PlanV1: it names a socket component, a list of plug components, and (optionally) rename bindings between them. The fusion's *output* is a synthetic component ID that later fusions or the top-level plan may reference as a `provider_id`. `emit.rs` topologically sorts the fusion DAG, runs each fusion in turn (reusing `compose_with_wac_graph`), and stores the byte-output in `component_map` keyed by the fusion id. The top-level composition then runs against the extended `component_map`.

### New PlanV1 field(s)

`types.rs`:
```rust
pub struct FusionSpec {
    /// Synthetic component id for this fusion's output. Must not collide
    /// with any real ComponentSpec.id. Referenced by later fusions and by
    /// the top-level plan as if it were a real component.
    pub id: ComponentId,
    /// The socket component (must exist in `components` or be an earlier
    /// fusion's id).
    pub socket_id: ComponentId,
    /// Plug components (each must exist in `components` or be an earlier
    /// fusion's id).
    pub plug_ids: Vec<ComponentId>,
    /// Optional per-fusion rename bindings, same semantics as
    /// `PlanV1::bindings` but scoped to this fusion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<ImportBinding>,
}

pub struct PlanV1 {
    // ...existing fields unchanged...
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fusions: Vec<FusionSpec>,
}
```

Canonical ordering: `fusions` sorted by `id` ascending, same rule as `components`. Skipped from CBOR when empty so pre-fusion plan digests are byte-identical.

Fusion outputs do **not** carry a precomputed digest in the plan JSON — the digest is derived at compose time from `(socket_bytes, plug_bytes..., fusion.bindings)`. This is what makes the fusion determinism-safe.

### `emit.rs` multi-pass driver

Sketch in `compose_internal` (line 157):
```
1. Load real component bytes as today.
2. If plan.fusions is empty, proceed as today.
3. Otherwise, topo-sort plan.fusions by dependency (each fusion depends on
   its socket_id and plug_ids). Detect cycles → PlanCycleDetected.
4. For each fusion in topo order:
     a. Build a sub-PlanV1 with root=fusion.socket_id,
        components=<real+earlier fusion outputs referenced>,
        bindings=fusion.bindings.
     b. Recursively invoke compose_with_wac_graph on the sub-plan.
        (Sub-fusion never needs to walk the wac-CLI subprocess or
        wrapper paths — the graph path already handles everything
        the fusion needs, including renames from Improvement #1.)
     c. Validate the resulting bytes as a WASM component.
     d. component_map.insert(fusion.id, composed_bytes).
5. Run the top-level compose_with_wac_graph against the extended
   component_map.
```

### Edge cases

- **Fusion ID collision.** Validation must reject `fusion.id` that matches any `ComponentSpec.id`. `plan.rs::validate_schema`.
- **Dangling references.** A fusion's `socket_id`/`plug_ids` must refer to either a real component or an earlier fusion (topo order matters). Validated in a new `validate_fusions` phase.
- **Empty plug list.** A fusion with zero plugs is a no-op and should be rejected (or promoted to a raw component reference — reject is simpler).
- **Cache.** `compute_emit_key` (line 116) hashes the plan bytes; extending PlanV1 with `fusions` transparently propagates. Fusion sub-composition results should also be memoized so a plan with the same fusion recipe reuses cached bytes — add a per-fusion `compute_fusion_key(fusion, sub_component_digests)` and reuse the `blobs.put` path.
- **Wac-CLI subprocess path.** Fusion recipes cannot be expressed to the `wac` CLI at the top level. `compose_with_wac_plug` (line 283) must dispatch to `compose_with_wac_graph` when `plan.fusions` is non-empty — same gating rule as Improvement #1.
- **`compose_with_wrapper` fallback.** Same story; reject fusion plans reaching the wrapper path.

### Test additions

- Unit tests in `plan.rs`: `fusion_referencing_unknown_component_rejected`, `fusion_cycle_rejected`, `fusion_id_collides_with_component_rejected`, `fusion_roundtrip`.
- Integration test in `emit.rs`: two-stage plan mimicking `composed-app` at a smaller scale (one adapter + one app + one router). Verify the composed output has the expected outer-world exports.
- Conformance vector: `conformance/vectors/fusion-plan.cbor` + hash for canonical-encoding stability.
- `compose-rdf` round-trip: `comp:fusion` blank-node with `comp:socket`, `comp:plug` (repeatable), `comp:fusionBinding` predicates.

### LoC estimate (refined from ~200)

- `types.rs`: ~30 LoC (FusionSpec + PlanV1 field + docs)
- `plan.rs`: ~80 LoC (validation phases: id-uniqueness, ref-check, cycle-check, ordering — needs a topo sort that also runs during validation)
- `emit.rs`: ~120 LoC (topo sort helper, multi-pass driver, sub-plan builder, cache-key extension, gate updates on wac-CLI and wrapper paths)
- `compose-rdf/lib.rs`: ~40 LoC (read + write + three new predicates)
- Docs: ~10 LoC (`COMPOSITION_INTEGRATION.md` vocabulary + a short "chained composition" section)
- **Total production: ~280 LoC.** Original estimate of ~200 undercounted the `compose-rdf` round-trip and the validation-time topo sort. Tests add another ~150.

---

## Together — do they interact? One PR or two?

**Two PRs, land #1 first.** They interact only via the sub-composition inside a fusion: with #1, a fusion can itself use renames (which is what makes #2 useful for adapter-in-the-middle patterns beyond `composed-app`). Landing #1 alone completely eliminates the `demos/composed-app/adapters/` layer and the `build.sh` two-stage pipeline. Landing #2 without #1 is possible but leaves fusions unable to express the very ambiguity-breaking that motivated the adapters — a fusion with one socket and multiple plugs exporting the same interface is still ambiguous without a rename primitive.

Ordering rationale:
- **#1 is small (~75 LoC), self-contained, and delivers immediate value** (deletes the adapters directory in `demos/composed-app`; removes the `wac plug` shell fanout from `build.sh`).
- **#2 is larger (~280 LoC), architectural, and speculative** — nothing in `wasmos-httpd` currently needs it once #1 lands. Land it when the second use case arrives (an adapter-in-the-middle that does non-trivial work, not just a rename).

There is one micro-dependency worth flagging: the sub-composition invocation inside the fusion driver (Improvement #2, `emit.rs` step 4b) calls `compose_with_wac_graph`, which is exactly the path Improvement #1 patches. Merge order matters for line numbers but not for semantics — the rename-aware wiring loop is a strict superset of today's wiring loop.

---

## Alternative — could `wasmos-httpd` do this locally, in `crates/cli/src/compose.rs`?

**Yes, and it would be defensible for Improvement #1 only.** `crates/cli/src/compose.rs` (419 LoC today) is where `wasmos compose` lives; it already wraps compose-core. A `wasmos-httpd`-local variant would:

1. **Skip the adapter layer at plan-materialization time.** Read `plan.json`, detect any binding whose `import_name != export_name`, drop it into a fork of `compose_with_wac_graph` that uses the CLI-local rename map. Requires vendoring or forking ~200 LoC of compose-core's emit path, since the wiring loop is not exposed as a hook.
2. **Or: shell out to a locally-built `wasmos-compose-local` binary** that reads an extended plan schema and drives `wac-graph` directly, then hands the composed bytes to `wasmos http serve`. This is architecturally cleaner (no fork of compose-core internals) but adds a build artifact and a per-project schema divergence.

**Cost/benefit:**
- **For:** Independence from the upstream maintainer's timeline. No cross-repo coordination.
- **Against:** Any fork of `compose_with_wac_graph` inherits the maintenance burden of tracking upstream fixes to wac-graph integration, cache-key derivation, validation, and the wac-CLI/wasm-compose fallback dispatch. That's precisely the work compose-core exists to centralise. Improvement #1 upstream is ~75 LoC and touches a widely-tested code path with existing round-trip conformance vectors; a local fork would touch the same volume of code with none of that scaffolding.
- **Verdict:** Upstream Improvement #1 unless the maintainer is unresponsive on the order of weeks. The change is small, the win is concrete (deletes an adapters directory from a live demo), and the subtype-checker finding removes what the round-fanout-1 notes flagged as the largest risk. Improvement #2 is not worth doing locally under any scenario — the surface area is too large.

## Outcome

`expressible_today` for Improvement #1 (small, self-contained patch, no wac-graph change needed). `needs_upstream` for Improvement #2 (larger schema and driver change; not required for `composed-app` and not worth forking locally).
