# cargo-component vs. wit-bindgen 0.60 — upstream status

**Verdict: Outcome B. A patched fork is not viable right now.**

Every wasm-component crate in this workspace pins its build recipe to
plain `cargo build --target wasm32-wasip2 --release` followed by
`wasm-tools component new`, because `cargo component build` decodes
the compiled module through wit-component 0.227 and rejects the
custom-section shape that wit-bindgen 0.60 emits (`[async]<name>`
export names, `context.get`-family canonical builtins, etc.). We
investigated upgrading cargo-component to accept wit-bindgen 0.60
output. This document is the definitive answer for why we are
sticking with the workaround.

## 1. Upstream state

- Latest crates.io release: **0.21.1** (2025-03-17). This is what
  `cargo install cargo-component` installs. It pins:
  - `wit-bindgen-core = "0.41.0"` / `wit-bindgen-rust = "0.41.0"`
  - `wit-parser / wit-component / wasm-metadata / wasmparser = "0.227.0"`
  - `wasm-pkg-client = "0.9.0"`
- `main` HEAD: `1495f61` (2025-07-14). No further commits since. Same
  version pins as 0.21.1.
- Open PRs on `bytecodealliance/cargo-component`: #316, #348, #400.
  None touches the wit-bindgen / wasm-tools version pins.
- Relevant closed issue **#405** ("cargo-component codegen fails when
  using a `stream` type", closed 2025-07-14). Maintainer response from
  `pchickey`:

  > cargo-component doesn't have proper support for the async
  > component model yet, and it isn't something we're super interested
  > in supporting prior to the async component model being stabilized
  > as part of the WASI 0.3 release. While under development, the
  > async component model syntax and binary format are changing
  > frequently, and it is up to the user to keep all of their
  > toolchain — wit-bindgen, wasm-tools, wasm-component-ld if
  > applicable — on compatible releases.

So upstream is deliberately parked at wit-bindgen 0.41 / wasm-tools
0.227 until WASI 0.3 lands. That aligns with the nightly
`wasm32-wasip3` target date of 2026-09-08; a follow-up
cargo-component release is plausible after that, but there is no PR
in flight today.

## 2. Feasibility of a patched fork

The bump wit-bindgen 0.41 → 0.60 is not mechanical. We tried it in a
scratch fork of `bytecodealliance/cargo-component@main`, branch
`wasmos/wit-bindgen-0.60`, with the workspace bumped to:

- `wit-bindgen-core / wit-bindgen-rust = 0.60.0`
- `wit-parser / wit-component / wasm-metadata / wasmparser /
  wasmprinter = 0.254.0`
- `wat = 1.254.0`
- `wasm-pkg-client = 0.9.0` (unchanged; see §3 below)

That produced **29 compile errors** across two API surfaces.

### 2.1 wit-parser 0.227 → 0.254

- `WorldItem::Type(TypeId)` → **struct variant**
  `WorldItem::Type { id, .. }`. Every match arm in
  `src/bindings.rs` and `src/generator.rs` breaks.
- `WorldItem::Interface { id, stability }` now has three new required
  fields: `docs`, `external_id`, `span`. cargo-component builds
  `WorldItem::Interface { .. }` in five places to synthesise merged
  target worlds; none of the new fields have a natural source-level
  value from cargo-component's inputs.
- `wit_parser::Interface` gained required fields `clone_of` and
  `span`. cargo-component calls `resolve.interfaces.alloc(Interface { .. })`
  twice.
- `wit_parser::World::include_names` was removed; replaced by `span`.
  cargo-component sets `include_names: Default::default()` when
  fabricating the target world.
- `TypeDefKind` gained `Map(Type, Type)` and
  `FixedLengthList(Type, u32)` variants. Every exhaustive `match` on
  `TypeDefKind` in `src/generator.rs` (the "unimplemented body"
  printer) needs new arms with real Rust type emission.
- `Resolve::select_world` signature changed from
  `select_world(pkg: PackageId, world: Option<&str>)` to
  `select_world(pkgs: &[PackageId], world: Option<&str>)` (multi-root
  packages). Three call sites break.
- `UnresolvedPackageGroup::parse` error type changed from
  `anyhow::Error` to `(SourceMap, ParseError)`, which does not
  implement `std::error::Error`. `parse_file` was removed entirely;
  callers must switch to `Resolve::push_file` / `push_path`.
- `wit_parser::Function::params` changed from
  `Vec<(String, Type)>` to `Vec<Param>` (typed struct). The
  destructure in the `UnimplementedFunction` printer breaks.

### 2.2 wasm-metadata 0.227 → 0.254

`wasm_metadata::AddMetadata` is now `#[non_exhaustive]` and its
`Option<T>` fields are wrapped in `AddMetadataField<T>` (a setter
API). `add_component_metadata` in `src/lib.rs` constructs an
`AddMetadata { .. }` literal, which is not permitted on a
`#[non_exhaustive]` struct from an external crate; every field also
has the wrong type. The rewrite is a mechanical but repository-wide
change to a builder-style call chain, plus a new
`AddMetadata::to_wasm` signature to check.

### 2.3 wit-bindgen-rust 0.41 → 0.60

- `AsyncConfig` was removed; replaced with `AsyncFilterSet`
  (which lives in `wit-bindgen-core`, not `wit-bindgen-rust`).
- `Opts` gained fields: `map_type: Option<String>`,
  `merge_structurally_equal_types: Option<Option<bool>>`,
  `enable_method_chaining: bool` (and, on 0.62, three more:
  `additional_type_attributes`, `additional_member_attributes`,
  `chainable_methods`). Since `Opts` is not `#[non_exhaustive]`,
  cargo-component *can* set them all to `Default::default()` — but
  every new release adds more fields, so this is a treadmill.
- `RustWasm::generate(&Resolve, WorldId, &mut Files)` no longer
  exists with that signature. The 0.60 flow generates through
  `WorldGenerator::generate(&mut self, resolve, world, files)` on
  the `wit-bindgen-core` trait, with `RustWasm` implementing it.
  The call site in `src/bindings.rs` must switch to the
  trait-object form.

### 2.4 Total change budget

The fork carries the six version bumps plus code changes to:

- `src/bindings.rs` — Opts fields, AsyncFilterSet, RustWasm trait
  call, five WorldItem/Interface literal fixups, WorldItem::Type
  destructure, UnresolvedPackageGroup path.
- `src/generator.rs` — same WorldItem/Interface fixups, plus two
  new TypeDefKind variants with real Rust emission, plus the
  `Function::params` destructure.
- `src/lib.rs` — full rewrite of `add_component_metadata` against
  the wasm-metadata setter API.
- `crates/core/src/registry.rs` — UnresolvedPackageGroup error
  conversion.

This is a multi-day port, not a mechanical bump, and every field the
port has to invent (`Interface::span`, `WorldItem::Interface::docs`,
`WorldItem::Interface::external_id`) is data cargo-component doesn't
have a source for when it synthesises target worlds. The upstream
maintainer would need to design those inputs; a downstream fork ends
up guessing values that will need re-doing when upstream ships its
own port.

## 3. Alternative — vendor via `[patch.crates-io]`?

**Not applicable.** `[patch.crates-io]` only affects dependency
resolution for crates compiled *as part of the current workspace*.
cargo-component is a **binary tool** installed by
`cargo install cargo-component`; its transitive dependency versions
were fixed at install time. Adding
`cargo-component = { git = "…" }` under `[patch.crates-io]` in
`wasmos/Cargo.toml` would only take effect if some workspace crate
depended on `cargo-component` as a library — nothing does, and
nothing should.

The only ways to run a patched cargo-component would be:

- `cargo install --git <fork> cargo-component`, or
- vendor the fork under `wasmos/vendor/cargo-component/` and add a
  `just install-cargo-component` recipe that installs from that
  path.

Either shape requires developers (and CI) to install a non-upstream
binary and re-install it whenever we bump. The maintenance load
outweighs the benefit given §1 and §2.

## 4. Recommendation

Keep the existing workaround. Every wasm-component crate that has to
consume wit-bindgen 0.60 output already builds via:

```sh
cargo build --target wasm32-wasip2 --release
wasm-tools component new target/…/foo.wasm -o dist/foo.component.wasm
```

The recipes documenting this shape live in `wasmos/justfile`
(around lines 118, 175-200, 286-310, 644-670),
`wasmos/wasi-rs/justfile` (around line 291), and
`wasmos/wasi-rs/docs/cm-async-intrinsics.md`. When cargo-component
publishes a release that tracks wit-bindgen 0.60+ (expected after
WASI 0.3 stabilises alongside the wasip3 target date of
2026-09-08), we can revisit and drop the workaround in one sweep
rather than maintaining a fork.

### Signals to watch

The original list below was written when the `wasm32-wasip3` target
was still a nightly promise. The **recheck appendix (§5)** below
supersedes the ordering; the primary signal is now cargo-component's
own `main` branch or a new tracking issue there.

- cargo-component release notes past 0.21.1
  (`https://github.com/bytecodealliance/cargo-component/releases`).
- cargo-component issue #405, and any successor issue.
- wasm-pkg-client releases past 0.16.1 (2026-08-19 dropped the
  warg-client transitive that pinned wasm-tools 0.219, so the
  wasm-pkg-common chain is no longer the bottleneck).

## 5. Recheck appendix (2026-09-15)

The precondition pchickey named in §1 has been satisfied — the
`wasm32-wasip3` target was promoted to **tier 2** in
[rust-lang/rust #161940](https://github.com/rust-lang/rust/pull/161940),
merged 2026-09-10. Release-notes tracking is
[#162588](https://github.com/rust-lang/rust/issues/162588); a std-side
build failure (`target_env = "p3"` mapping) is tracked open in
[#161479](https://github.com/rust-lang/rust/issues/161479). The
"async component model isn't stable" objection is no longer live.

**Upstream cargo-component has not reacted.** As of 2026-09-15:

- Latest release: still **v0.21.1** (2025-04-07). No new tag.
- `main` HEAD: still **`1495f614`** (2025-07-14). Zero commits since.
- Issue #405: still closed, no follow-up comments, no successor
  tracking issue.
- Open PRs (#316, #348, #400): still do not touch the wit-bindgen /
  wasm-tools pins.

Meanwhile the port target has drifted further. §2's budget was
written against wit-bindgen 0.60 (August 2026); the current stable
is **wit-bindgen 0.62.0** (2026-09-10), with wasm-tools now at
**1.259.0** (2026-09-10). The 0.62 release added three more `Opts`
fields on `RustWasm` (`additional_type_attributes`,
`additional_member_attributes`, `chainable_methods`) — §2.3's
"treadmill" note continues to apply.

### Updated recommendation

Same as §4: keep the workaround. The bottleneck is upstream
willingness, not our tooling.

### Updated next-check signal

Not calendar-based. The primary signal is now event-based:

- **Any commit on `bytecodealliance/cargo-component` `main` past
  `1495f614`.** Cheap poll:
  `gh api repos/bytecodealliance/cargo-component/commits?per_page=1 | jq '.[0].sha'`
  compared against `1495f614`.
- Or a new issue / PR on that repo referencing WASI 0.3 / async
  component model / wit-bindgen 0.60+ tracking.

Given the tier 2 landing, upstream movement is now plausible but
has not started — the ball is upstream.

### Corrections to earlier sections

- **§1**'s "aligns with the nightly wasm32-wasip3 target date of
  2026-09-08" is historical; the target actually landed as tier 2
  via PR #161940 on 2026-09-10.
- **§2** was written against wit-bindgen 0.60; the current stable
  is 0.62.0. Any future port must account for the additional Opts
  fields.
- **§4**'s in-repo workaround remains authoritative. Line-number
  references to `wasmos/justfile`, `wasi-rs/justfile`, and
  `wasi-rs/docs/cm-async-intrinsics.md` are still valid; no
  workaround has been dropped or evolved.
- **§4 "Signals to watch"** — the wasip3 target signal has fired,
  so the primary signal is now cargo-component's own `main` branch
  or a new tracking issue there.
