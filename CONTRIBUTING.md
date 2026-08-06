# Contributing to wasmos-crdt

Thanks for looking at the code. This document covers the ground a
contributor needs before opening a PR: how the tree gets built, what
tests must pass, the coding conventions in force, and where the
recipe for adding a new provider lives.

## How this repo is built

The maintainer has been landing changes through a multi-agent
fan-out pattern — several isolated `git worktree` copies branch off
`main`, each agent working a scoped task in parallel, and the
outputs merge back into `main` in quick succession. That explains
two things a fresh reader will notice: the change log in the design
doc (§14) is heavy with "landed same day" entries because a whole
phase (P1, P2, P3, P4) plus its follow-ups often lands in one push,
and the git log has more merge commits than a single-threaded
workflow would produce. This is one workflow that works; **standard
PRs against `main` are welcome and expected too.** Nothing in the
tooling assumes the fan-out pattern.

## Local development

The workspace is standard cargo. The `Makefile` wraps the
combinations you will run most often:

```text
make test       # cargo test --workspace --all-features
make lint       # cargo clippy --workspace --all-targets -- -D warnings
make fmt        # cargo fmt --all
make fmt-check  # cargo fmt --all --check  (matches the CI gate)
make example    # cargo run --example shared_config -p wasmos-crdt-registry
```

Under the hood the CI gate is: format check, clippy at workspace
pedantic (see `Cargo.toml [workspace.lints.clippy]`), the full
workspace test suite, and WIT validation via `wasm-tools component
wit wit/wasmos-crdt.wit`. All four steps must pass; `make ci` runs
the whole workflow under `nektos/act` in a local container if you
want to reproduce the cloud runner. `make ci-wit` is the fast
subset for WIT-only edits.

If a test change surfaces a race, prefer `cargo test --workspace
--all-features -- --test-threads=1` while you diagnose — the
providers are all `Send + Sync` and the tests do sync work, but
per-provider open-document registries share a mutex, so serial
runs are useful for isolating a mystery.

### Guest-component integration test

`crates/wasmos-crdt-host/tests/guest_integration.rs` is an end-to-
end test that builds a real `.wasm` component
(`crates/wasmos-crdt-guest-example`), wires it against the host
bindings, and round-trips a Loro-backed document through the WIT
ABI. It is opt-in — the default `make test` skips it and CI does
not run it — because the guest crate needs a wasm toolchain the
core workflow does not require:

```text
cargo install cargo-component     # one-time
rustup target add wasm32-wasip1   # or wasm32-wasip2

make guest-test                   # runs the feature-gated test
```

Under the hood `make guest-test` runs
`cargo test -p wasmos-crdt-host --features guest --test
guest_integration`. The test drives `cargo component build
--release` on the guest crate on first run; if `cargo-component`
is not installed it prints a diagnostic and passes rather than
failing — a missing toolchain is not a regression. The guest crate
is excluded from the workspace (root `Cargo.toml`'s
`workspace.exclude`) and carries a nested `[workspace]` stub in
its own manifest so its `wit-bindgen-rt` dependency does not
attempt to compile against the host toolchain.

## Coding conventions

Small set, applied uniformly:

- **`#![forbid(unsafe_code)]` at every crate root.** No exceptions
  in-tree today; adding an exception is a design decision with an
  ADR entry, not a local choice.
- **Workspace clippy pedantic.** The `[workspace.lints.clippy]`
  block in `Cargo.toml` is authoritative. `module_name_repetitions`,
  `doc_markdown`, `missing_errors_doc`, and `missing_panics_doc` are
  the four allow-listed lints; the rationale for each is inline. If
  you need another `#[allow(...)]`, keep it targeted to the item or
  module it applies to, with a one-line comment above it explaining
  why. Don't broaden the workspace allow list without discussion.
- **Comment density on the high side.** Look at
  `crates/wasmos-crdt-loro-provider/src/lib.rs` — every non-obvious
  decision (why the peer-id is minted this way, why the root
  subscription wires before the doc is handed out, why registry
  cleanup on drop tolerates a poisoned mutex) is stated inline.
  The design doc is the "why"; the code carries a compressed
  reminder at the point of use. New code should read the same way.
- **Doc comments on every public item.** The `///` runs at the trait,
  struct, enum, module, and free-function level. Provider crates use
  intra-doc links (`[`SubCap::Doc`]`) rather than raw names.
- **Tone matches the design doc.** Short paragraphs, definite claims,
  occasional worked example. Avoid hedges and pep-talk lines.

## Commit conventions

Conventional commits per <https://conventionalcommits.org/en/v1.0.0>.
Subject lines lower-case after the type prefix; the body wraps at
around 72 columns and explains the *why*, not the *what*. No
emoji. No references to Claude / Anthropic / any specific AI tool
in commit messages, PR descriptions, or code comments — the design
doc names the human owner and the rest of the tree stays neutral.

## Adding a new provider

See [`docs/adding-a-provider.md`](docs/adding-a-provider.md). That
document distils the P1 (Loro) / P2 (yrs) / P3 (Automerge) / P4
(rust-crdt) landings into a step-by-step recipe: crate layout,
trait obligations, framing, peer identity, single-open registry,
the four change-event shapes seen so far, registration into the
three-provider test surface, and where the landing note goes in
the design doc.

## Change-log discipline

[`CHANGELOG.md`](CHANGELOG.md) at the repo root is the change log.
New landings append an entry under `## Unreleased` — one entry per
landing, matching the tone of the existing bullets (present tense,
definite, links to the specific tests that lock the behaviour,
notes on scope reductions or follow-ups). When a release lands,
group `Unreleased` entries under the release header (see the
0.1.0 subheadings — `Wire contract`, `Backends`, `Registry and
consumers`, `Change events`, `Nested paths`, `Testing and tooling`,
`Docs` — for the shape). Design-doc §1–§13 change only when a
shape decision changes; prefer appending to `CHANGELOG.md` first
and folding into §11 (rollout) when a follow-up closes a caveat
noted on land day. The `README.md` status paragraph and the layout
tree stay in sync with §11 when a new provider ships. Design §14
now holds only a pointer to `CHANGELOG.md` — do not add entries
there.
