# Changelog

All notable changes to `wasmos-crdt` land here. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); the design
doc's §14 used to hold this content and is now cross-referenced.

New landings append under `## Unreleased` and get grouped into
`Added` / `Changed` / `Deferred` (or into release-shaped subheadings
matching the ones under 0.1.0 below when a burst of same-day work
lands together). One entry per landing, matching the tone of the
existing bullets: present tense, definite, links to the specific
tests that lock the behaviour, notes on scope reductions or
follow-ups.

## Unreleased

### 2026-08-06 — dual wasip2 + wasip3 host wiring

- **Simultaneous wasip2 + wasip3 target support on the host
  landed.** The wasmos:crdt WIT interface is version-neutral (no
  `wasi:io` imports, no `stream<T>` / `future<T>`), so a single
  `wasmos-crdt-host` binary can wire a guest component through
  either WASI ABI without any change to the CRDT surface — only the
  linker step branches. The `guest` cargo feature on
  `wasmos-crdt-host` split into two mutually-additive successors:
  `guest-wasip2` (pairs the host bindings with
  `wasmtime_wasi::p2::add_to_linker_sync`, the shape the shipped
  guest example targets today) and `guest-wasip3` (pairs them with
  `wasmtime_wasi::p3::add_to_linker` and also flips on
  `wasmtime/component-model-async` + `wasmtime/component-model-bytes`
  because the p3 canonical-ABI lowerings depend on them).
  `guest = ["guest-wasip2"]` stays as an alias so pre-split
  `--features guest` invocations do not change behaviour. The
  optional `wasmtime-wasi = "47"` dep flipped to
  `default-features = false` so each feature explicitly opts in to
  the p2 or p3 axis rather than silently inheriting the crate's
  `default = ["p1", "p2"]`. The wasip2 test
  (`tests/guest_integration.rs`) retains its behaviour and asserts
  unchanged — 2 passing tests when the toolchain is present. A
  parallel wasip3 test (`tests/guest_integration_wasip3.rs`) is
  scaffolded: its `build_linker` free function actually wires
  `wasmtime_wasi::p3::add_to_linker` alongside the CRDT bindings
  and compiles cleanly under `cargo test --workspace --all-features`,
  proving the p3 linker path composes with the shared `WasiView`
  trait projection. Runtime execution is `#[ignore]d` with a
  descriptive reason because the *guest* half of the round-trip
  cannot be built today — `rustup target list | grep wasm32-wasip`
  returns only `wasm32-wasip1` and `wasm32-wasip2`, and
  cargo-component 0.21.1 has no wasip3 build path either. When
  either tooling gap closes, removing the `#[ignore]` attribute and
  pointing a `load_guest_wasm_p3` helper at the new artefact is a
  one-line runtime change; every other piece of the wiring is
  already in place and exercised by the type checker on every CI
  run. `wasmtime_wasi::p3` itself is marked *"experimental,
  unstable and incomplete"* by upstream — this landing takes on
  that same stability boundary for the p3 path. The guest crate
  (`wasmos-crdt-guest-example`) is unchanged — its wasm32-wasip1
  build satisfies the wasip2 test, and there is no equivalent
  wasip3 build target today. `make guest-test` unchanged (aliased
  to `make guest-test-wasip2`); `make guest-test-wasip3` added,
  filters through to "0 passed / 1 ignored" until the tooling
  arrives. Design §11.1 (new subsection) records the shape,
  README's Host embedder section documents the two features, and
  CONTRIBUTING's Guest-component integration test section walks
  the tooling block for the wasip3 half. The
  `wasi:io/streams`-based change-event redesign flagged in §12.1
  stays deferred — this landing is host wiring only, not a WIT
  interface change.

### 2026-08-06 — deferred follow-ups closing out

- **`wasmos:crdt/interop-ops@0.1.0` value-level bridge landed.**
  Closes the §7 "reserved but not shipped" slot with the honest
  0.1 shape: a `wasmos-crdt-interop` crate whose `ValueBridge`
  reads every named root container from a source `CrdtDocument`
  and reconstructs the equivalent tree on a target `CrdtDocument`,
  using only the trait surface. Any (source, target) pair the
  trait covers is legal, including same-provider round-trips (the
  design flags the more-efficient `state_vector` / `export_state`
  / `apply_delta` path as a should-prefer). Coverage: Map / Array
  / Text / Counter / Set, which is every container kind
  implemented by more than one backend. Tree and MovableList in
  the caller's roots list surface as `BridgeSkip` entries in the
  returned `BridgeReport` — both are Loro-only source *and*
  target, so cross-backend translation has nothing to compare
  against. New WIT interface `interop-ops` with `bridge-root` /
  `bridge-skip` / `bridge-report` records + a `bridge(source,
  target, roots)` fn, exported from `crdt-provider` and imported
  by `crdt-consumer-full`. New `SubCap::Interop` variant on the
  provider trait — the resolver machinery now sees interop as a
  first-class capability. Rust surface: `CrdtInterop` trait,
  `ValueBridge` struct, `BridgeRoot` / `BridgeReport` /
  `BridgeSkip` / `BridgeError` value types; deps limited to
  `wasmos-crdt-types` + `wasmos-crdt-provider` + `thiserror` at
  compile time — every backend provider crate is a **dev-dep
  only** because bridging works over trait objects. Wire-format
  translation stays out of scope; the framing mismatch remains
  the honest error a caller sees when it tries to apply a Loro
  delta to a yrs document. Ten tests: five unit
  (`bridge_report_is_default_clean`,
  `total_bridged_sums_every_kind`, `render_path_joins_components`,
  `render_path_with_key_brackets_key`, `bridge_root_new_stores_fields`)
  + five integration (`loro_to_yrs_bridges_map_and_text`,
  `yrs_to_loro_bridges_counter_and_set`,
  `automerge_to_crdts_bridges_counter_only`,
  `bridge_skips_unsupported_kinds_and_reports`,
  `bridge_within_same_provider_still_works`) covering all four
  registered providers as source and as target. Explicit
  `roots: &[BridgeRoot]` argument chosen over a trait-side
  `list_roots(&self)` method because adding a listing API would
  require every backend to expose an iteration primitive it
  doesn't have today (Loro's arena walker, yrs's `Doc::root_refs`,
  Automerge's `Automerge::keys` on ROOT, rust-crdt's separate
  `DocState.counters` / `.sets` maps — four distinct shapes);
  documented as a future revision candidate. §7 rewritten to
  move the "reserved but not shipped" line into a "landed as a
  value-level bridge; wire-format translation still out of scope"
  note documenting the non-goals.
- **Guest-component integration test landed.** Closes the
  deferred host-bindings follow-up. New crate
  `wasmos-crdt-guest-example` (kept outside the workspace via
  `workspace.exclude` plus a nested `[workspace]` stub in its own
  manifest, because its `wit-bindgen-rt` dependency does not
  compile on the host toolchain) exports a single
  `run(document-id: string) -> string` from an `example:crdt-guest`
  package that imports `wasmos:crdt/doc + map-ops + array-ops +
  text-ops + counter-ops + set-ops` — the same six sub-interfaces
  the host-side `crdt-consumer` binding covers. The guest opens
  a document under the caller-supplied id (provider pinned to
  `"loro"`), opens a `["config"]` map and a `["stats"]` counter,
  writes `log_level=info` + `count=42` + `+7`/`-2`, reads them
  back, and returns a compact JSON-shaped summary. Built with
  `cargo-component` 0.21.1 (wraps `wit-bindgen` + `wasm-tools
  component new`) — cargo-component's `[package.metadata.component
  .target.dependencies]` block points at the repo-root `wit/`
  directly so the wasmos:crdt WIT is not duplicated in the
  guest's own `wit/deps/`. The compiled artefact lands at
  `crates/wasmos-crdt-guest-example/target/wasm32-wasip1/release/
  wasmos_crdt_guest_example.wasm` and carries wasi:cli / wasi:io
  imports from the wasip1 → component adapter alongside the
  wasmos:crdt imports the guest actually uses. New feature
  `guest` on `wasmos-crdt-host` gates the integration test
  (`tests/guest_integration.rs`); it pulls in `wasmtime-wasi = 47`
  as an optional dep so the WASI imports can be satisfied by
  `wasmtime_wasi::p2::add_to_linker_sync` alongside the CRDT
  bindings. The test uses a bespoke `TestState { host: HostCrdt,
  wasi_ctx: WasiCtx, wasi_table: ResourceTable }` and wires the
  host bindings via the underlying
  `bindings::CrdtConsumer::add_to_linker::<TestState, HostCrdtData>
  (linker, |s| &mut s.host)` — the top-level `add_to_linker`
  wrapper hardcodes `T = HostCrdt` and cannot host WASI alongside.
  On first run the test shells out to `cargo component build
  --release`; if `cargo-component` or a `wasm32-wasip1` target is
  missing the test emits a "install these to run this" diagnostic
  and passes rather than failing. Two tests: the round-trip
  assertion on every field in the summary, plus a deterministic-
  across-instances check that instantiates the guest twice with
  different document ids and confirms both paths return the same
  counter/map/log_level values. `make guest-test` runs the pair.
  Deliberately NOT wired into CI (`.github/workflows/ci.yml`
  unchanged): the wasm toolchain would triple the CI base image
  size and the surface the test locks is stable ABI shape, not
  something that regresses without a corresponding source change
  visible in the workspace-level `host_wiring.rs` suite. README
  `Host embedder` section + `CONTRIBUTING.md` "Guest-component
  integration test" section document the local-run recipe.

## 0.1.0 — 2026-08-05

Every entry below dates to 2026-08-05: the 0.1 line landed in a
multi-agent fan-out burst (see `CONTRIBUTING.md` for the workflow
that explains the clustering). Subheadings sort the entries by
concern rather than by commit order.

### Wire contract

- **Draft 1.** Initial write-up. Covers §1–§13.
  Blockers for Draft 2: resolution of §12 (change-subscription
  shape, path syntax, peer-id lifecycle).
- **Draft 2.** Resolved §12.1–§12.5 for 0.1: polling
  subscription, `list<string>` path, string-typed document-id
  (provider-side UUIDv5 optional), provider-minted peer-id with
  continuity round-trip, one handle per (instance, document-id).
  Also folded the CRDT-list interface rename (`list` collides with
  the WIT built-in `list<T>`; renamed to `array`) into §5.2 and §4.
  Ready for P0 (WIT + types + provider trait).
- **`DocConfig::bootstrap` landed.** Closes the §7.1
  deferred follow-up. New WIT enum `bootstrap-mode` with variants
  `auto` / `seed` / `join` and a matching `bootstrap` field on
  `doc-config`; mirrored in Rust as `BootstrapMode` on `DocConfig`
  with `#[derive(Default)]` selecting `Auto` so existing callers
  upgrading through `..Default::default()` see no behaviour change.
  Provider posture: Automerge is the only backend where root-
  container identity is op-order sensitive, so it logs a
  `tracing::warn!` on `Join` against a fresh document (naming the
  concurrent-plant hazard the design §7.1 note describes) and a
  `tracing::debug!` on `Seed` acknowledging the seeder intent;
  Loro / yrs / crdts accept the field, ignore it, and document at
  the `open()` call site that their root-container identity is
  name-derived. `tracing` added as a dep to the Automerge provider
  only — the other three don't need to log anything. Five new
  tests: `bootstrap_mode_default_is_auto` in
  `wasmos-crdt-types` locks the `Default` selection;
  `automerge_join_on_fresh_doc_logs_warning`,
  `automerge_seed_is_silent_operation`, and
  `automerge_auto_is_silent_operation` in the Automerge provider
  cover the three postures via `tracing-test`'s `#[traced_test]`
  attribute (installs a subscriber and gives us `logs_contain`);
  the four provider `identity_and_pinning` unit tests each open
  with `BootstrapMode::Seed` as a case, proving the field is
  accepted without breaking the open path. The warning is advisory
  — apply_delta from the seeder still recovers the correct shape as
  long as it lands before the joining peer touches any root
  container locally. §7.1 rewritten to move the "deferred" line
  into a "landed" note documenting the three variants.

### Backends

- **P1 landed.** Loro provider (`wasmos-crdt-
  loro-provider`) covers doc + map + array + text + counter + set +
  tree + movable-list; awareness stays uncovered pending yrs. Six
  integration tests validate framing, provider-mismatch rejection,
  concurrent-edit convergence for map / text / tree. Documented
  scope reductions folded into §11 P1 bullet.
- **Loro movable-list uses native identity.** The item
  ids surfaced by `movable-list::insert` are now hex-encoded Loro
  `Cursor` bytes (`loro::cursor::Cursor::encode`), decoded back on
  `delete` / `move-item` and resolved to the current index via
  `LoroDoc::get_cursor_pos`. Replaces the interim position-derived
  synthetic scheme, which stored per-adapter `id → last-known-index`
  state that did not survive the natural open-mutate-drop pattern
  and would have addressed the wrong element after a remote insert
  even if it had. New integration test
  `movable_list_id_survives_remote_shift` exercises the concurrent-
  shift case that the synthetic scheme failed on.
- **P2 landed.** yrs provider (`wasmos-crdt-yrs-
  provider`) covers doc + map + array + text + set + awareness.
  Counter, tree, movable-list deliberately absent — first exercise
  of the resolver's "not every sub-cap is covered" path
  (three unit tests assert `MissingGrant` on each). Seven
  integration tests parallel Loro's plus the awareness-roundtrip
  test. Awareness uses yrs 0.27's built-in `yrs::sync::Awareness`
  (the standalone y-sync crate pins yrs 0.17). Cross-provider
  delta rejection verified against synthetic `loro`-framed input
  — the two providers' framing is uniform even though their wire
  formats are incompatible.
- **yrs counter sub-cap.** Follow-up on the P2
  scope call: `wasmos-crdt-yrs-provider` now covers
  `wasmos:crdt/counter-ops@0.1.0` via a PN-counter modelled on a
  single `YMap`. Keys are the flat `pos:<client-id>` /
  `neg:<client-id>` scheme (chosen over nested `YMap { pos, neg }`
  because nested-container plumbing is not yet in the 0.1 provider
  path handling); values are `Any::BigInt(i64)`; each peer only
  writes its own two keys so LWW-per-key is exact. `value()`
  walks the map once, summing pos and neg with `saturating_add`;
  adversarial overflow clamps at `i64::MAX` / `i64::MIN` rather
  than panicking. Two provider-level unit tests plus four
  two-peer integration tests (single-writer snapshot roundtrip,
  concurrent `+3` / `+5` → `+8`, concurrent `+5` / `−2` → `+3`,
  zero-then-decrement → `−4`). Registry integration test surface
  updated in lockstep: `counter_request_picks_loro_uniquely`
  became `counter_request_prefers_loro_over_yrs` (both providers
  qualify; Loro still wins on Prefer with a `ChosenByRank`
  reason); `counter_plus_awareness_finds_nobody...` was replaced
  by `tree_plus_awareness_finds_nobody...` to keep the "no
  single provider covers X + Y" pattern (tree is loro-only,
  awareness is yrs-only); the pinned-yrs missing-sub-cap test now
  uses `Tree` in place of `Counter`. §4 backend matrix reflects
  the new coverage; §11 P2 landing note updated to remove the
  "counter absent" caveat.
- **P3 landed.** Automerge provider
  (`wasmos-crdt-automerge-provider`) covers doc + map + array +
  text + counter. Third exercise of the resolver's "not every
  sub-cap is covered" path — set / tree / movable-list /
  awareness are deliberately absent. Six integration tests
  parallel Loro's plus a counter-concurrent-increments
  convergence test that exercises Automerge's integer-native
  counter (the sub-cap where this provider outperforms Loro's
  `f64`-based one). Framing uses the `save()` /
  `save_after(heads)` / `load_incremental()` wire shape rather
  than the interactive sync protocol; state-vector encoding is
  a plain concatenation of 32-byte `ChangeHash` values framed
  under the crate-wide `WMCRDT01` magic. Peer identity is
  `ActorId` bytes verbatim (16-byte default, matching
  Automerge's inline `TinyVec` layout). Cross-provider delta
  rejection verified against synthetic `loro`-framed input —
  three-provider framing is uniform even though the wire
  formats are pairwise incompatible.
- **P4 landed.** rust-crdt primitives provider
  (`wasmos-crdt-crdts-provider`) covers doc + counter + set only —
  the deliberately-narrow surface documented in §11 P4. Counter is
  `crdts::PNCounter<u64>`; set is `crdts::Orswot<String, u64>`;
  peer identity is a u64 encoded as 8-byte LE (matching Loro's
  wire shape). Fourth exercise of the resolver's "not every
  sub-cap is covered" path — map / array / text / tree /
  movable-list / awareness all deliberately absent and surface
  `MissingGrant` (locked by `open_map_reports_missing_grant`).
  Wire is state-based (the only shape rust-crdt supports without
  a home-rolled dot-context tracker): every `export_state`
  serialises the whole in-memory `DocState` as bincode, framed
  under the crate-wide `WMCRDT01` magic + the `"crdts"` provider
  id. `export_delta_since(_)` ignores its state-vector argument
  and returns the full state; `state_vector()` returns an empty
  framed payload — both documented in the trait impl. State-based
  merge is commutative + associative + idempotent, locked by a
  double-apply integration test. Nine integration tests cover
  snapshot roundtrip / concurrent-increment / mixed +/-
  convergence / idempotency for counter, add-remove / observed-
  remove / snapshot-elements convergence for set, plus the
  cross-provider mismatch and missing-grant boundary. Registry
  integration test surface picked up in the follow-up landing
  documented below ("P4 registry integration").
- **ContainerCreated parity across Loro / yrs.**
  Closes the §12.1 follow-up flagged earlier ("Loro and yrs
  currently don't emit ContainerCreated at all"). Both providers
  now translate container-plant events into
  [`ChangeKind::ContainerCreated`] with the same path shape the
  Automerge provider uses: parent path + slot, i.e. the new
  container's own path. Loro sources these from the existing
  `subscribe_root` batch — `Diff::Map` `updated` entries carrying
  a `Some(ValueOrContainer::Container(_))` and `Diff::List`
  `Insert` items carrying a container payload become
  ContainerCreated instead of the pre-existing MapSet /
  ArrayInsert; a `Container::Counter` / `Container::Tree` /
  `Container::MovableList` payload lands with the corresponding
  wasmos `ContainerKind`. To make the plant observable
  immediately after `open_*` (rather than waiting for a
  subsequent mutation to trigger `AutoCommit`'s buffer flush),
  `walk_to_parent_map` and the walker macro now call
  `doc.commit()` right after any newly-planted intermediate or
  terminal — a no-op when no plant happened, so pre-existing
  containers pay nothing. yrs sources ContainerCreated from the
  per-container observer callbacks — `EntryChange::Inserted` /
  `EntryChange::Updated` on Map flavour whose new-value `Out`
  variant is `YMap` / `YArray` / `YText`, and `Change::Added`
  values with the same discrimination on the Array observer. The
  Set flavour never sees a container (adapter writes `Any::Null`
  only) so it stays on the SetAdd route. Two new caveats
  documented on the yrs `events` module: the fine-grained
  observer contract means the **parent** container must have been
  opened at least once for the plant to surface (no observer
  covers an un-opened parent); and root-container get-or-insert
  does not surface ContainerCreated on either backend — Loro/yrs
  treat named root handles as ambient (matches Automerge's
  empty-path drop). Five integration tests per provider
  (`nested_map_plant_surfaces_container_created`,
  `nested_array_plant_surfaces_container_created`,
  `nested_text_plant_surfaces_container_created`,
  `deeply_nested_plant_surfaces_at_immediate_parent`,
  `apply_delta_surfaces_container_created_on_receiver`) plus a
  Loro-specific `nested_counter_plant_surfaces_container_created`
  covering the native counter container. §12.1 status line
  updated; the follow-up caveat is resolved.

### Registry and consumers

- **Registry landed.** `wasmos-crdt-registry`
  crate — `CrdtRegistry` with `register(provider, rank)` and
  `pick(&[SubCap]) -> Result<Pick, PickFailure>`. Rank hint
  (`Prefer` / `Neutral` / `Fallback`) with registration-order
  tie-break inside a tier; explicit `Pick` explanation
  (`UniqueMatch` vs `ChosenByRank { rank, others }`) and
  `PickFailure::explain()` matching the wasmos-graph Phase 6
  pick-explanation shape. 9 unit tests + 8 integration tests
  (`tests/two_provider_resolution.rs` with loro + yrs registered):
  baseline picks Loro (Prefer), counter/tree pick Loro uniquely,
  awareness picks yrs uniquely, `counter + awareness` fails with
  per-provider missing-cap rejections, `open(cfg, requested)`
  wires the pick through to a live document, pinning bypasses
  rank but is still coverage-checked before dispatch. Registry
  goes before wasmos-graph integration — that maps
  `PickFailure::explain()` into the ResolvedGraph explanation
  surface in a follow-up ADR in the wasmos repo.
- **P4 registry integration.** The rust-crdt provider is
  now wired into the registry's integration test surface and the
  `shared_config` example alongside Loro and yrs. Rank choice:
  `RankHint::Fallback` — matches the design §11 P4 language that
  this provider "may never ship if no consumer materialises", keeps
  every rank-tie outcome stable (Loro still wins the counter and set
  requests both providers already covered), and reserves the crdts
  document surface for callers who pin it explicitly. Test file
  renamed `two_provider_resolution.rs` → `three_provider_resolution.rs`.
  Two existing tests changed: `counter_request_prefers_loro_over_yrs`
  → `counter_request_prefers_loro_over_yrs_and_crdts` with the
  `others` list now `[yrs, crdts]`; `tree_plus_awareness_finds_nobody...`
  extended to assert crdts appears in `considered` with `missing =
  Tree` (first uncovered sub-cap in request order). Three new tests:
  `set_request_prefers_loro_with_two_other_qualifying_providers`
  (mirrors the counter shape on set), `pinning_crdts_bypasses_rank_for_counter_and_set`
  (Fallback rank overridden by an explicit pin on a doc + counter +
  set request), `counter_only_pick_with_crdts_pinned_uses_crdts`
  (Fallback rank overridden by an explicit pin on a doc + counter
  request the resolver would otherwise route to Loro). The other
  six tests (`baseline_request_prefers_loro`,
  `awareness_request_picks_yrs_uniquely`,
  `tree_request_picks_loro_uniquely`,
  `open_writes_to_the_picked_provider`,
  `open_with_pinned_provider_bypasses_rank`,
  `open_with_pinned_provider_missing_sub_cap_errors`) pass
  unchanged — crdts misses at least one sub-cap in each of those
  requests. The `[with counter]` line of the `shared_config`
  example's narration now reads
  `— rank Prefer, other qualifying providers: yrs, crdts`; the
  tree + awareness failure demo continues to fire because crdts
  covers neither.
- **Host bindings landed.** `wasmos-crdt-host` crate:
  wasmtime host-side WIT bindings for the `crdt-consumer` world
  backed by `CrdtRegistry`. Wasmtime `47.0.3` with the
  `component-model + runtime + cranelift` features; the `bindgen!`
  macro emits per-interface `Host` / `HostDocument` /
  `HostMapHandle` / … traits plus a top-level
  `CrdtConsumer::add_to_linker` that gets rewrapped as
  `wasmos_crdt_host::add_to_linker(&mut Linker<HostCrdt>)`. The
  `HasData` marker is `HostCrdtData` with
  `type Data<'a> = &'a mut HostCrdt`, so `impl Host* for &mut
  HostCrdt` covers every dispatch. Resource-table shape: `document`
  → `DocEntry { inner: Result<Box<dyn CrdtDocument>, CrdtError>,
  fallback_document_id, fallback_provider_id }`, and each container
  handle → `HandleEntry { doc_rep, path }` — every guest call
  re-opens the container through the parent document's trait
  method, because `Box<dyn CrdtMap + '_>` borrows the doc for its
  lifetime and cannot survive across guest calls. Bindgen marker
  enums (`Document`, `MapHandle`, …) are unconstructible, so
  `Resource<T>` is cast by rep at the ABI boundary
  (`Resource::new_own(rep)`). The WIT `document.constructor` has no
  return type, so a failed `CrdtRegistry::open` is stored inside the
  resource; identity accessors return the config-supplied strings
  and the first fallible method surfaces the underlying error.
  `OpenError` collapses into `CrdtError::MissingGrant` /
  `CrdtError::Io` because the WIT `crdt-error` variant has no
  distinct "no provider registered" case. Convert helpers in
  `convert.rs` do total translations (`Value`, `CrdtError`,
  `DocConfig`, `ChangeEvent`, `ContainerKind`, `ContainerRef`); 5
  unit tests exercise the round-trips. Test surface (15 total): 8
  unit + 7 integration (`tests/host_wiring.rs`) — `add_to_linker`
  is idempotency-checked; a `Store<HostCrdt>` roundtrips through
  `HostCrdt::new`; the resource-table cast is exercised by opening
  a document, opening a map/text handle, doing get/set/insert
  cycles, and confirming `state_vector` / `export_state` return
  nonempty bytes after a write; a "poisoned document" test
  registers no providers, opens the doc, and asserts the fallback
  identity accessors plus the first fallible method surface the
  error. Guest-component integration deferred — needs a separate
  `wit-bindgen` guest crate and a `wasm32-wasip2` toolchain, out of
  scope for 0.1. Non-scope: JS/WAMR bindings, guest-side
  wit-bindgen scaffold, `wasmos_capability::Provider` bridge.

### Change events

- **Change events landed.** `take-pending-changes`
  no longer returns an empty vec on either provider. Loro wires a
  single `subscribe_root` on the `LoroDoc` at open time; the
  callback translates each `ContainerDiff` into one or more
  `ChangeEvent`s and pushes them into an `Arc<Mutex<Vec<ChangeEvent>>>`
  that the polling method drains. Root and nested containers both
  surface — the callback reads the walked path straight off
  `ContainerDiff::path` (see the nested-events follow-up
  below); the original landing shipped with root-only translation
  as a v0.1-single-element-path shortcut, promptly widened once
  the nested-container adapters landed. yrs wires per-root-container
  observers (`MapRef`/`ArrayRef`/`TextRef::observe`) installed
  lazily on the first `open_map`/`open_array`/`open_text`/
  `open_set` for a given root — chosen over a single
  `Doc::observe_update_v2` because typed events translate directly
  to the `ChangeKind` variants without re-decoding opaque update
  bytes. The fine-grained shape matches Loro's granularity; the
  cost is a documented caveat — a remote peer touching a
  never-opened container on this side does not surface until the
  caller opens it. Translation tables and precision notes
  (counter `f64→i64` saturating cast on Loro; text splice unit
  divergence — Loro Unicode scalars vs yrs UTF-8 bytes) live in
  the two provider `events` modules. Loro adds 9 integration
  tests (`local_{map_set,map_delete,text_insert,text_delete,
  array_ops,counter_increment}_surfaces_*`, plus
  `apply_delta_surfaces_events_on_receiver`,
  `concurrent_edits_surface_on_apply`, `second_drain_returns_empty`);
  yrs adds 10 (parallel coverage plus `local_set_ops_surface_*`
  and `reopening_container_does_not_double_fire`). yrs's counter
  initially surfaced as `MapSet(pos:<client>)` / `MapSet(neg:
  <client>)` events since it's modelled on a Map — that leakage
  was resolved in the events follow-up below via an
  `ObservedAs::Counter` observer flavour that sums the pos/neg
  deltas per callback fire. §12.1 decision line updated to
  reflect the delivered shape; §11 P1/P2 stub caveats removed.
- **Loro change events cover nested containers.**
  Follow-up to the change-events landing above: the Loro callback
  no longer skips diffs on `ContainerID::Normal` targets. Every
  `ContainerDiff` already carries a walked `path: &[(ContainerID,
  Index)]` populated by Loro at event-dispatch time (same arena
  walk `LoroDoc::get_path_to_container` would take, without the
  extra state-lock hop). The callback maps that segment vector to
  the wasmos `Path` (`Vec<String>`) by projecting each `Index`
  through `Display`: `Key(k) → k`, `Seq(n) → decimal`, `Node(id)
  → peer@counter`. Root diffs continue to produce `[name]`; nested
  diffs now surface at the full `[outer, inner, …]` path, matching
  the walkers landed by the nested-paths change. Empty paths (a
  rare "detached / not-yet-reachable" case Loro documents on
  `get_path_to_container`) skip silently rather than emit a
  zero-length wasmos path. Tree diffs stayed skipped at this landing
  purely because no matching flat `ChangeKind` variant existed yet;
  that gap was closed in the tree-events follow-up
  further down.
  4 new integration tests (`nested_{map_set,array_insert,
  text_insert}_surfaces_at_full_path` plus
  `apply_delta_surfaces_nested_events_on_receiver`).
- **yrs `CounterDelta` translation + nested-container
  observers.** Two related follow-ups on the change-event surface,
  landed together. First, `ObservedAs::Counter` variant added to
  the yrs provider's observer registry: the counter's backing
  `YMap` events are now translated into a single scalar
  `ChangeKind::CounterDelta(i64)` per callback fire rather than
  leaking the raw `MapSet(pos:<client>)` / `MapSet(neg:<client>)`
  events. Batching is *per-callback* (yrs fires observers once per
  committed transaction): `c.increment(3); c.increment(5)`
  produces two events `CounterDelta(3)` + `CounterDelta(5)`
  because each mutation opens its own `transact_mut`; a remote
  `apply_delta` carrying multiple pos/neg updates sums to one
  `CounterDelta`. Delta math on `Updated` uses
  `new.saturating_sub(old)`; `pos:` contributes positively,
  `neg:` negatively; every step uses saturating arithmetic so an
  adversarial overflow clamps at `i64::MAX` / `i64::MIN` matching
  the `value()` policy. Second, observer keying moved from
  `(root_name: String, flavour)` to `(path: Vec<String>,
  flavour)`; the `if path.len() == 1` gate on every adapter is
  gone so nested Map/Array/Text/Set/Counter containers register
  their own observers and emit `ChangeEvent`s at their full path.
  Five new integration tests
  (`counter_local_increment_surfaces_counter_delta`,
  `counter_apply_delta_surfaces_counter_delta_on_receiver`,
  `nested_{map_set,text_insert,counter_increment}_surfaces_at_full_path`);
  §12.1 status line updated to note the path-based keying.
- **Loro tree mutations surface as `ChangeKind`.**
  Follow-up to the change-events landing above: `Diff::Tree` no
  longer skips. The Loro callback walks the batch's
  `TreeDiff::diff: Vec<TreeDiffItem>` and translates each item's
  `TreeExternalDiff` action — `Create { parent, .. }` →
  `TreeCreateNode { node, parent }`, `Move { parent, .. }` →
  `TreeMoveNode { node, new_parent }`, `Delete { .. }` →
  `TreeDeleteNode { node }`. Node ids surface as
  `TreeID::to_string()` (`peer@counter`), the same shape
  `LoroTreeAdapter` already hands back from `create_node`, so a
  consumer can feed a `TreeCreateNode.node` straight back into
  `tree.move_node(node, …)` without conversion. `TreeParentId::Root`
  maps to `None` (the natural "no parent" the caller passed to
  `create_node`); `TreeParentId::Deleted` and `TreeParentId::Unexist`
  also collapse to `None` — neither is round-trippable through
  `move_node`, matching the projection `LoroTreeAdapter::parent`
  already applies. Emission order within a batch follows Loro's
  `TreeDiff::diff` order, which is the causal order the underlying
  operations were applied in (append-order in
  `loro_internal::delta::tree::TreeDiff::compose`); a parent-create
  therefore precedes its child-create in the emitted stream,
  matching the order a downstream consumer needs to rebuild a
  mirror tree. `ChangeKind` grew three variants
  (`TreeCreateNode { node, parent }`,
  `TreeMoveNode { node, new_parent }`, `TreeDeleteNode { node }`);
  the WIT `change-kind` variant grew the matching three arms via
  new `tree-create-node-detail` / `tree-move-node-detail` records
  plus a bare-string `tree-delete-node(string)` (single-field
  variants don't need a named record). Five new integration tests
  in `crates/wasmos-crdt-loro-provider/tests/change_events.rs`
  (`local_tree_create_node_surfaces_tree_create_node`,
  `local_tree_child_create_surfaces_with_parent`,
  `local_tree_move_node_surfaces_tree_move_node`,
  `local_tree_delete_node_surfaces_tree_delete_node`,
  `apply_delta_surfaces_tree_events_on_receiver`). §12.1 status
  line updated: tree diffs are no longer skipped on the Loro side;
  yrs/Automerge/rust-crdt providers do not model a tree CRDT, so
  the new variants are Loro-only in practice today.
- **Automerge change events landed.**
  `wasmos-crdt-automerge-provider::take_pending_changes` no longer
  returns an empty vec — the new `events` module translates
  Automerge patches into `ChangeEvent`s and drains them into a
  shared `Arc<Mutex<Vec<ChangeEvent>>>` on the document. Wire is
  `AutoCommit::diff_incremental()` harvested opportunistically:
  every container-adapter mutation (`map.set`, `array.insert`,
  `text.splice_text`, `counter.increment`, …) runs one
  `diff_incremental` after its op is applied so
  `AutoCommit`'s naturally-batched transactions become
  per-mutation commits — without that step, a `push; push;
  delete` sequence would coalesce inside Automerge's
  `patch_builder` into a single `Insert` patch with a trimmed
  value list and the individual events would never surface.
  `apply_delta` runs the same harvest so remote-origin patches
  land in the same buffer. Chose `diff_incremental` over an
  observer pattern because Automerge 0.10 exposes no callback
  surface — the observation model is pull-based (`make_patches`,
  `diff_incremental`), and the internal `PatchLog` already
  captures ops from local `Transactable` calls *and* from
  `load_incremental` uniformly, so no per-container observer
  bookkeeping is needed. Translation table lives in
  `events::translate_patch` and covers `PutMap` / `DeleteMap` /
  `PutSeq` / `Insert` / `SpliceText` / `DeleteSeq` (parent-type
  disambiguation on the DeleteSeq → Text/List route via
  `AutoCommit::object_type`) / `Increment` — `PutMap`/`PutSeq`
  with an object or `ScalarValue::Counter` value emit
  `ContainerCreated` rather than `MapSet`/`PutSeq`; empty-path
  events (patches on the unnamed root) are dropped so consumers
  only see events at wasmos-addressable paths. Nine integration
  tests parallel the Loro / yrs coverage plus a
  `nested_map_set_surfaces_at_full_path` case that mints a nested
  structure through a bare `AutoCommit`, wraps it as a wasmos
  framed delta, and `apply_delta`s it into the wasmos document to
  exercise the multi-hop path walker. §12.1 status line updated;
  §11 P3 stub caveat removed.
- **crdts change events landed (state-based diff
  shape).** `wasmos-crdt-crdts-provider::take_pending_changes`
  now returns real events instead of the P4 empty-vec stub.
  rust-crdt is state-based (`crdts::CvRDT::merge` is the entire
  mutation surface for a remote update), so there is no per-op
  observation callback to hook. The provider ships a *dual-path*
  shape:
  * **Path A (local mutations)** — the container adapters
    (`CrdtsCounterAdapter`, `CrdtsSetAdapter`) push a
    [`ChangeEvent`] directly into the document's
    `Arc<Mutex<Vec<ChangeEvent>>>` pending buffer after each
    `increment`/`decrement`/`add`/`remove` call. This is
    intent-preserving one-to-one translation: the adapter knows
    exactly which op was requested and emits the matching
    `CounterDelta`/`SetAdd`/`SetDelete`. `decrement(n)` emits
    `CounterDelta(-n)` with saturating negation for the
    `n == i64::MAX` corner.
  * **Path B (remote `apply_delta`)** — `apply_delta` snapshots
    each named primitive's read view before merge, merges, then
    diffs the two readings and emits reconstructed events.
    Counter uses `PNCounter::read` (BigInt); if the total
    changed, emit a single `CounterDelta(post - pre)` saturated
    to `i64`. Set uses `Orswot::read().val` (`HashSet<String>`);
    elements in `post \ pre` become `SetAdd`, elements in
    `pre \ post` become `SetDelete`. Idempotent re-apply is
    naturally quiet: `pre == post` on the second merge produces
    no events.
  Path B is coarser than the callback-driven backends: a batch
  of remote counter contributions from multiple peers collapses
  into a single scalar `CounterDelta` because the diff observes
  the net effect on the local total, not the per-peer or per-op
  breakdown. Consumers wanting per-peer attribution should pick
  Loro / yrs / Automerge. Every crdts event carries a
  single-element `[name]` path — rust-crdt has no
  nested-container model (`root_slot` rejects `len != 1`
  paths). Eight integration tests
  (`local_counter_increment_surfaces_counter_delta`,
  `local_counter_decrement_surfaces_negative_delta`,
  `local_set_{add,remove}_surfaces_set_{add,delete}`,
  `apply_delta_surfaces_counter_delta_diff`,
  `apply_delta_surfaces_set_add_and_delete_from_diff`,
  `idempotent_apply_delta_stays_quiet_on_second_apply`,
  `second_drain_returns_empty`). §11 P4 stub caveat rewritten;
  §12.1 status line now names all four delivering providers.

### Nested paths

- **Nested-container paths landed.** Both
  `wasmos-crdt-loro-provider` and `wasmos-crdt-yrs-provider` now
  accept `path: list<string>` with `len >= 1`; empty paths remain
  rejected. Semantics: implicit create-or-open (§12.2 landed
  note). Loro walker uses `LoroMap::ensure_mergeable_*` per hop;
  yrs walker uses `MapRef::insert(&mut txn, key, <Prelim>::default())`
  after a `get(txn, key)` kind check. Kind mismatch at any hop —
  intermediate or terminal — returns `crdt-error::invalid-path`
  naming the observed vs. requested kinds. `value::container` on
  set/insert stays rejected in 0.1: consumers open a nested handle
  at the deeper path instead. 8 new unit tests (4 per provider)
  plus 2 integration tests exercising round-trip through
  export-state / apply-delta.

### Testing and tooling

- **Benchmarks landed.** New crate
  `wasmos-crdt-bench` stands up a criterion-based suite across
  the four registered providers. Six groups: `map_insert`
  (100 / 1 000 / 10 000 entries, Loro / yrs / Automerge),
  `map_read` (10 000-entry population, 256 pseudo-random gets,
  same three providers), `text_splice` (1 000 fixed 10-byte
  chunks, same three), `counter_increment` (10 000 `+1` calls,
  all four), `snapshot_roundtrip` (`export_state` +
  `apply_delta` on a medium map+text workload for the op-based
  three, counter+set for crdts), and `concurrent_merge`
  (two peers × 100 disjoint edits then bidirectional
  `export_delta_since` / `apply_delta`; op-based three use maps,
  crdts uses OR-set). Not wired into CI — consumers run
  `cargo bench -p wasmos-crdt-bench` and read the HTML reports
  criterion writes under `target/criterion/`. Fairness caveats
  are documented in the harness comments and the crate README:
  yrs's counter is a `YMap`-based PN-counter (three map ops per
  `increment`, expected to run behind the other three on the
  counter group); crdts is state-based (`export_delta_since`
  transfers full state on every sync, O(state) rather than
  O(new-ops)); and Loro's `f64` counter matches Automerge's
  `i64` throughput but loses precision above `2^53` (a
  correctness constraint that never surfaces in the bench
  range but always matters at pick-a-backend time).
- **Benchmark baseline captured.** Ran the full
  `wasmos-crdt-bench` suite on an Apple M2 Max / macOS 15.5 /
  `rustc 1.97.1 stable` release build; per-group medians and a
  fastest-to-slowest ordering per group are now written up under
  "Baseline results" in `crates/wasmos-crdt-bench/README.md`.
  Headline surprise: yrs edges Loro on `counter_increment`
  (~11 ms vs ~18 ms per 10 000 ops), contradicting the harness's
  a-priori "yrs should be noticeably slower on counter" prediction
  — the prediction is left in place as an honest before/after
  contrast rather than rewritten out.

### Docs

- **Second worked example landed.** A
  `collab_document` example
  (`crates/wasmos-crdt-registry/examples/collab_document.rs`, runnable
  via `cargo run --example collab_document -p wasmos-crdt-registry`)
  exercises the sub-caps `shared_config` leaves out: Text
  (concurrent title inserts), Counter (concurrent votes summing to
  five), and Tree (concurrent section moves). Each phase asserts
  cross-peer convergence and dumps one host's
  `take_pending_changes` stream so the reader watches the
  change-event surface flow. Tree is Loro-only, so the resolver
  picks Loro naturally without an explicit pin — the example runs
  through the same three-provider registry `shared_config` builds.
  Observations worth noting: (a) the Counter stream reads the
  local-per-op / imported-batched split cleanly — three self +1
  events plus one lump-sum +2 on host A, mirrored the other way on
  host B; (b) the Tree stream after two divergent moves surfaces
  ten events on the receiver (a delete-then-recreate reconciliation
  pass plus the moves themselves), which is Loro's honest tree-diff
  shape, not a wasmos-crdt translation gap. README updated to list
  both examples under a shared "Try it" heading.
- **Contributor docs landed.** Two new files at the
  top level. `CONTRIBUTING.md` is the entry point: how the tree
  gets built (the multi-agent fan-out pattern that explains the
  same-day change-log clustering, with the standard-PR path
  called out equally), the `make test` / `make lint` /
  `make fmt` / `make ci` cargo-plus-act loop, the workspace
  clippy-pedantic + `#![forbid(unsafe_code)]` conventions, and
  conventional-commit discipline. `docs/adding-a-provider.md` is
  the recipe distilled from the P1/P2/P3/P4 landings: crate
  layout, `PROVIDER_ID` + `IMPLEMENTS` const shape, framing
  contract (`FramedDelta::encode` on export, `decode` +
  `ProviderMismatch` on import), peer-identity encoding (each
  provider's chosen shape flattened to `list<u8>` at the wire),
  the `Arc<Mutex<HashSet<String>>>` single-open registry, the
  four change-event shapes the existing providers landed
  (Loro single-subscription, yrs per-container observers,
  Automerge pull-based diff, rust-crdt local-emit + pre/post-
  diff), registration into
  `three_provider_resolution.rs` + `shared_config.rs`, and the
  two-peer-sync + change-events integration-test baselines. Both
  documents are prose-first and pointer-heavy; they reference the
  existing provider crates by path rather than inlining code
  larger than a ten-line skeleton.

## Historical

The design doc's §14 previously carried this running change log
inline. It now holds a pointer to this file; future entries land
here under `## Unreleased` rather than in the design doc.
