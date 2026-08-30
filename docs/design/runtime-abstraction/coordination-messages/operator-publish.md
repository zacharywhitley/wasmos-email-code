# To the operator — crates.io publish coordination

The ADR-0029 wasmos runtime-abstraction arc landed
(2026-08-30) and is ready to publish. This is the last item
blocking every downstream consumer from switching off git-rev
pins to semver version pins — the single change that
eliminates the "divergent-rev" bug class that hit the Phase 6
workstream three times.

## What's ready

Six publish-candidate crates, all metadata-complete
(license, repository, homepage, keywords, categories,
rust-version, publish = true):

1. `wasmos-runtime-api-macros` — leaf; syn/quote/proc-macro2
   only.
2. `wasmos-runtime-api` — depends on #1 for the
   `#[host_iface]` proc-macro re-export.
3. `wasmos-runtime-conformance` — depends on #2.
4. `wasmos-runtime-wasmtime-v48` — depends on #2 +
   wasmtime 48.0.x.
5. `wasmos-runtime-wasmtime-edge` — depends on #2 + tracks
   latest validated wasmtime major.
6. `wasmos-runtime-select` — feature-gated selector between
   adapters at build time.

Publish order matters — cargo won't accept #2 until #1 is
published, etc. `publish-to-crates-io.md` has the exact
order + per-crate notes.

## Two blockers

1. **Operator credentials for crates.io.** Whoever holds the
   Tegmentum account credentials for crates.io needs to run
   the six `cargo publish` commands.
2. **Namespace ownership decision.** The `wasmos-*` prefix
   isn't yet claimed on crates.io. Decision needed on
   whether to squat additional namespace (`wasmos-runtime-*`
   subprefix beyond the six above) or wait for actual demand.

## Dev + CI gates already in place

Every gate that catches "publish would fail" runs today:

- `just publish-check` — dev-time `cargo package --no-verify`
  on the leaf + metadata scan on the other 5.
- `just quickstart-example` — regresses on API drift.
- `just doc` — rustdoc with `broken_intra_doc_links = "deny"`.
- `just doc-md-check` — markdown link-check across the design
  docs + ADR.

So publish is one command per crate; nothing has to be fixed
first.

## What changes for consumers after publish

Every peer-repo consumer currently uses `git = "...", rev =
"..."` for wasmos-runtime-api (and any of the other five
crates they consume). After publish, they switch to
`version = "0.1"`. Then cargo's version resolver ensures a
single crate identity across the entire dep graph — the
divergent-rev bug class disappears.

**Coordination timing** — ideally within a week or two of
each peer-repo migration landing (see `ducklink.md`,
`girder.md`, `wasm-cm.md`, `tvm-wasm.md`,
`wasm-continuity.md` for status). The peer teams can either:

1. Wait for publish, then migrate (fewer git-rev pins to
   maintain during the migration).
2. Migrate now, then switch pin type when we publish (two
   deploys per repo but no waiting).

Either works — the peer-team messages don't force a choice.

## Post-publish next steps

Once published:

1. Each peer-repo's `Cargo.toml`: `git = { rev = "..." }` →
   `version = "0.1"` for every wasmos-* dep.
2. `[patch]` blocks in peer repos that were routing wasmos
   deps to a local checkout become optional (only needed
   during active wasmos-side development).
3. `state-of-the-abstraction.md`'s "The three coordination
   breaks + the mitigation" section can be retired.

## Verification the operator can run

Before publish:

    just publish-check
    just conform-runtime-abstraction-all

Both should be green. If either fails, don't publish — file
an issue.

After publish (for each of the six crates in order):

    cargo publish -p wasmos-runtime-api-macros
    cargo publish -p wasmos-runtime-api
    cargo publish -p wasmos-runtime-conformance
    cargo publish -p wasmos-runtime-wasmtime-v48
    cargo publish -p wasmos-runtime-wasmtime-edge
    cargo publish -p wasmos-runtime-select

crates.io indexes the new version within ~1 minute; verify
each via `cargo search wasmos-runtime-api` (etc.) before
moving to the next.
