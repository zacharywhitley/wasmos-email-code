# To the ducklink team

The ADR-0029 wasmos runtime-abstraction arc landed
(2026-08-30). Zero wasmos-side blockers remain for any of the
three ducklink migrations we've scoped:

## What's ready to migrate

- **`ExtensionStoreState` — Phase 6.2.d.2.** The production
  extension loader. All 27 Host trait impls have clean macro
  paths post Phase 6.7.e. Estimated **2-3 sessions** on your
  side. Recon: `phase-6-2-d-2-recon.md`.
- **`DotcmdState` — Phase 6.2.d.3.** Similar shape + scope to
  6.2.d.2.
- **sqlink async — Phase 6.2.e.** Largest consumer by usage
  volume; heavy async flavour use. Uses its own path through
  `datalink-dynlink` v0.1.x today; would use
  `datalink-dynlink-wasmos` once migrated.

`DynState` (Phase 6.2.d.1) already migrated via
datalink-dynlink-wasmos + is passing in production. That
proved out the migration pattern.

## Coordination note (avoid the divergent-rev trap)

The Phase 6 workstream hit three coordination breaks caused by
git-dep-rev pins diverging between wasmos and ducklink. Each
of the three migrations above will trigger the same risk
moment. The rhythm that works:

1. Land the migration on your side. Wasmos-side is done —
   zero wasmos changes needed for any of these three.
2. Bump `datalink-dynlink-wasmos`'s wasmos rev if needed +
   push.
3. Bump ducklink's `datalink-dynlink-wasmos` rev + push.
4. Run `cargo check --workspace` on ducklink AFTER the bumps
   to catch divergent-rev issues before they hit production.

The long-term fix is publishing wasmos to crates.io — that's
in the operator's queue. Once published, the git-rev
coordination goes away entirely (`version = "0.1"` on both
sides, cargo unifies).

## What you'll see if something breaks

If ducklink ends up on a different `wasmos-runtime-api` rev
than what `datalink-dynlink-wasmos` was built against, the
symptom is compile errors mentioning "expected
`wasmos_runtime_api::CompiledComponent`, found
`wasmos_runtime_api::CompiledComponent`" — same type name,
two different crate identities in the resolver. That's the
signal to check `cargo tree | grep wasmos-runtime-api` on
both sides.

## Timing

Runs entirely on your schedule. No hard deadline. Ideally
before the crates.io publish so the version-pin switch is a
one-step change rather than two.
