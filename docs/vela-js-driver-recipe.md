# Driving `@wasmos/dom-patcher` from JavaScript — recipe

Companion to `docs/vela-adopt-lane-api-friction-2026-09-30.md` item 3.
Captures the pattern for anyone driving DomPatcher directly from JS
(rather than from a wasm-cm runtime-guest) so the next such caller
doesn't rediscover the same trip-wires.

The custom-element-per-capability pattern (`web-vela/src/elements/`)
sidesteps this entirely — reach for it first if it fits.  This recipe
exists for the cases where a JS driver is genuinely the right shape:
tests, `shell.html`-style integration proofs, or a light adopter that
doesn't want a Rust guest.

## The three trip-wires

### 1. Always check `PatchResult.ok`

`DomPatcher.applyPatch` returns a discriminated union, not throws:

```ts
type PatchResult =
  | { ok: true; versionApplied: bigint }
  | { ok: false; kind: "version-gap"; expected: bigint; got: bigint }
  | { ok: false; kind: "security"; violations: SecurityViolation[] }
  | { ok: false; kind: "invalid-ref"; nodeId: string }
  | { ok: false; kind: "malformed"; message: string };
```

The first failure mode a JS driver hits is silently forgetting to
inspect `.ok`.  `version-gap` in particular is easy to hit — every
successful patch bumps `queuedVersion`, so any patch you build against
a stale snapshot fails.  The fix is bookkeeping, not retry:

```js
let currentVersion = mountVersion;
function drive(patchSet) {
    const set = { ...patchSet, fromVersion: currentVersion };
    const r = patcher.applyPatch(set);
    if (!r.ok) {
        console.error("patch rejected", r);
        throw new Error(`vela patch rejected: ${r.kind}`);
    }
    currentVersion = r.versionApplied;
}
```

### 2. Subtree ops must satisfy structural invariants

`insert-before`, `append-child`, and `replace-node` carry a `Subtree`.
`checkSubtreeInvariants` enforces:

- No duplicate node ids inside the subtree.
- `root` is present in `nodes`.
- Every node in `nodes` is reachable from `root`.
- No cycles.

Violations return `{ok: false, kind: "malformed", message: "..."}` —
not silent, but the message is the only clue about which invariant
tripped.  Build subtrees from a tree-shaped builder, not a flat list,
so the invariants hold by construction:

```js
function element(id, tag, children = [], attrs = []) {
    return { tag: "element", val: { id, tag, attrs, children: children.map(nodeIdOf) } };
}
function subtree(rootNode, descendants = []) {
    const nodes = [rootNode, ...descendants];
    return { root: nodeIdOf(rootNode), nodes };
}
```

### 3. Mount root is never a `replace-node` target

The mount root (`HTMLElement` passed to `DomPatcher.mount`) is
immutable.  `replace-node` operates only on cached descendants.  If
your driver wants to swap the "whole thing," build a wrapper element
as the mount root and rebuild its inner tree instead:

```html
<!-- Wrong: hydrating replaces the whole panel -->
<div id="panel"></div>
<!-- Right: panel is the mount root; inner tree is what your driver rebuilds -->
<div id="panel"><div id="panel-inner"></div></div>
```

## Pattern: snapshot-driven driver

For most panel-style UIs, the simplest driver is:
1. Hold a JS object as the "current state."
2. On state change, re-render to a `ViewSnapshot`, hand-diff against
   the previous snapshot to produce a `PatchSet`, apply.

There is no diff helper in `@wasmos/dom-patcher` today — that gap is
tracked in the friction doc as item 3.  Until it lands, either:

- Compute the diff by hand (adequate for small panels; use the
  version-bookkeeping pattern above).
- **Or use custom elements.**  A `<cognition-*>` custom element owns
  its own DOM and never talks to DomPatcher at all; you re-render into
  the shadow root with plain DOM mutations.  This is what
  `web-vela/src/elements/` does, and why the port stopped hitting
  patch-related bugs after the pivot.

## What's silent vs. what isn't

Trip-wires **that fail with a discriminated error** (visible if you
check `result.ok`):
- version gap, security violation, invalid ref, subtree invariants,
  duplicate node ids, unreachable descendants, cycles.

Trip-wires **that fail silently** (still worth naming):
- Forgetting to check `result.ok` at all.
- Building the mount root's HTML with server-side content that the
  hydrate pass doesn't recognize — hydrate returns
  `{kind: "unmatched-comment"}` etc., but only if you called
  `hydrate` instead of `mount`.
- Third-party custom elements inside a shadow root not getting their
  document-scoped stylesheets.  Not a DomPatcher issue; see item 4 in
  the friction doc.

## When to reach for custom elements instead

If your capability:
- Owns a self-contained UI (inputs, outputs, buttons).
- Doesn't need to be composed into a larger vela view server-side.
- Might be dropped into React/Vue/Svelte or plain HTML.

…then `web-vela/src/elements/_shared.mjs` + `initShell` is the shape
that pays off.  The friction doc's port evidence is that this beat
driving DomPatcher directly by ~10× in bug-count.
