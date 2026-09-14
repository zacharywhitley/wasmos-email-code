# Contributing

Short-form process notes. The design decisions themselves live in
[docs/decisions.md](docs/decisions.md); this file records the *conventions*
that keep the codebase honest about those decisions.

## Adding a new peer-framework adapter

Any new `packages/<framework>/` package that wraps `@wasmos/sdk` for a
peer framework MUST:

1. **Declare its D-007 fit tier in `packages/<framework>/README.md`.** The
   declaration is a header block near the top of the README, matching the
   shape already in `packages/angular/README.md` and `packages/htmx/README.md`:

   ```markdown
   ## Fit tier

   **Tier N — <clean|contested|shim> fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)).

   <one-paragraph justification: what maps onto Projection<T>, whether
    the framework contests the DomPatcher mount subtree, why the tier
    outcome falls out of those two answers>
   ```

   The regex an automated check runs is `\*\*Tier [0-9]+ [—-] ` on
   `packages/<framework>/README.md`.

2. **Answer D-007's two-question fit-tier audit in the PR description.**
   - Does the framework's reactive primitive map onto `Projection<T>`
     without adapter-side pumping?
   - Does the framework compete with `DomPatcher` for the mount subtree?

   Both "yes" → Tier 1, ship. First "yes" + second "yes" → Tier 2, do
   NOT ship (a contested-fit framework does not earn an adapter — see
   D-007 for why, and the Datastar removal in `8d4f309` for the concrete
   precedent). First "no" → Tier 3, ship as a shim. Reviewers check the
   answer against the two questions before accepting.

3. **Set the package.json `description` field to include the phrase
   "adapter for WasmOS".** This is what the automated check keys off to
   identify adapter packages. Every current adapter uses this phrase in
   its description; matching the convention keeps the check simple.

D-007's literal rule: shim-tier packages MUST document their tier;
clean-fit packages MAY. We enforce the stricter uniform rule (every
adapter documents its tier) because a clean-fit README with the tier
block visible is a useful cue to future reviewers that the fit was
audited.

### The automated check

Enforced by `scripts/check-adapter-tiers.sh`, wired into CI at
`.github/workflows/adapter-tier-check.yml`, and reachable locally via:

```
just check-adapter-tiers
```

A failing check either means a new adapter package is missing its
README or the README exists but lacks the tier block. Either way, add
the block described above and rerun.

## Commit messages

Conventional Commits (https://conventionalcommits.org/en/v1.0.0). Keep
the summary line under ~72 chars; put detail in the body.

## Decisions

Design decisions get a numbered entry in `docs/decisions.md` (D-NNN).
Amendments to an existing decision land as an "Amendment (date)"
subsection in the same entry, not as a new decision, unless the
amendment reverses the original stance.
