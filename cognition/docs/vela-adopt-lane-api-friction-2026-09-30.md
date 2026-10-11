# Vela adopt-lane API friction — 2026-09-30

Findings from porting the cognition demo (10 panels + 4 substrate-pending
placeholders + a shell integration) into `web-vela/` as a
`<cognition-*>` custom-element library.

The rate of low-level bugs on the adopt lane during this port was high
enough to be signal, not noise. Every individual bug had a plausible
explanation, but they clustered around API surface that should have
been drop-in.  This doc catalogs the smells with evidence and names
where the fix belongs.

Scope of this doc: the browser adopt lane specifically —
`wasmos` vela SDK (`@wasmos/sdk`, `@wasmos/dom-patcher`), `xet-wasm`
model fetcher, and the small set of shared helpers in
`web/src/runtime/`.  Not about the guest-side WIT surface (that lane
is separately tracked and is not showing the same friction).

## The pattern

Build a panel → it works → change something at a level that shouldn't
be causing problems (add a sibling element, opt out of shadow DOM,
reload after a stale download) → silent failure or cascading breakage
elsewhere.  Every fix required knowing about a Rust-side invariant,
a dev-server quirk, or a data-integrity state that the API surface
did not enforce.

## API-shape smells

### 1. `fetchModelViaXet` treats zero-byte artifacts as success

**Symptom.** `embed-e5` and other panels reported
`digest mismatch: expected sha256:4b8205be… got sha256:e3b0c442…`.
`e3b0c442…` is the sha256 of the empty byte string — meaning the OPFS
cache held a zero-byte file recorded as a "materialized" artifact,
and the fetcher happily returned it as a successful fetch until the
downstream WIT-side digest check tripped.

**Root cause.** The xet-wasm store surfaces `readAll()` as a byte
buffer.  Nothing at the store boundary refuses to return an empty
buffer, and nothing at the fetcher boundary treats
`bytes.length === 0` as "not fetched."  Every caller has to
re-implement the empty-bytes check.

**Where it should live.**
`web/src/runtime/xet-model-fetch.js` (or the xet-wasm store itself):
after materialize, verify `size > 0` before recording success.
Backstop: `openCognitionStore` should refuse to hand out a
zero-byte artifact via `readAll` — return an error variant instead.

**Current workaround.** `web-vela/src/elements/_shared.mjs::fetchModel`
adds an empty-bytes guard + auto-clear-and-retry.  Every consumer
that ever calls the fetcher has to duplicate this.

### 2. No "idle without boot" default for adopt elements

**Symptom.** `<cognition-speech>` and `<cognition-opencv>` sat on
`booting…` forever.  Both elements have no async fetch phase — they
are ready the moment they're constructed — but they inherited the
shared shell's default status.

**Root cause.** `makeStatusArea` in `_shared.mjs` hard-codes
`booting…` as the initial status text.  Elements that don't fetch
weights had no idea they needed to override, and there was no state
machine forcing them to.

**Where it should live.** The shared shell should default to `idle`
and elements *opt into* `booting…` when they start a real fetch.
Alternatively, the shell should require the element declare its boot
phase up-front (`initShell(this, { requiresBoot: true })`) so
"forgot to signal ready" fails loud at author time.

**Current workaround.** Each such element calls
`this._setStatus("ready — …")` in `connectedCallback`.

### 3. No snapshot-diff helper for JS drivers of DomPatcher

**Symptom.** Multiple `version-gap`, `malformed subtree`, and
"mount root immutable" surprises during the initial JS-driven port.
Each traced back to hand-authoring `ViewSnapshot` / `PatchOperation` /
`Subtree` shapes and forgetting either the version-bookkeeping or a
structural invariant.

**Correction to earlier read.** These failures are NOT silent —
`DomPatcher.applyPatch` returns a discriminated `PatchResult` with
named kinds (`version-gap`, `security`, `invalid-ref`, `malformed`)
and `checkSubtreeInvariants` reports each violation by message.  My
JS driver was ignoring `result.ok`.  Once you check the return, every
trip-wire has a legible name.  See
[`docs/vela-js-driver-recipe.md`](./vela-js-driver-recipe.md) for
the pattern.

**Actual API-shape gap.** There is no diff helper.  A JS caller
holding two `ViewSnapshot`s (previous, next) has to compute the
`PatchSet` by hand — no `computePatchSet(prev, next)` or
`snapshotToPatchSet(next)` helper.  That is where drivers keep
reinventing the same trip-wires.  A Rust guest doesn't need this
because the reactive framework upstream produces the diff for it;
JS callers pay the cost.

**Where it should live.**  In `@wasmos/dom-patcher` (or a paired
`@wasmos/dom-differ`):

```ts
export function computePatchSet(
    prev: ViewSnapshot,
    next: ViewSnapshot,
    fromVersion: bigint,
): PatchSet
```

Even a naïve implementation (subtree replacement on any change)
would shift the entire pattern from "author the wire" to "author
snapshots"; a future keyed diff can land under the same API.

**Current workaround.** Pivoted `web-vela/` to custom-element-per-
capability — `DomPatcher` is only driven from vela's own harness
(proven in `shell.html`), and each `<cognition-*>` element owns its
own DOM.  This is a real fix for the panel case, but it does not
help a future JS driver that genuinely wants to compose a vela view.
The recipe doc above codifies the version-bookkeeping + invariant
pattern for that case in the meantime.

### 4. Hosting third-party custom elements requires undocumented
    knowledge of shadow-DOM scoping

**Symptom.** `<cognition-pipeline-graph>` and
`<cognition-flow-editor>` rendered blank when they wrapped
`<vela-flow>` inside their shadow root.  `<vela-flow>` ships
stylesheets that target document scope; those don't cross the shadow
boundary.

**Root cause.** The shared shell defaults to shadow DOM.  Nothing in
the API says "if you host a third-party CE whose CSS is document-
scoped, opt out."  You find out because nothing renders.

**Correction to earlier read.** Empirically only 2 of 14 elements
opted out (both host `<vela-flow>`), so flipping the default would
break the 12 that rely on shadow isolation.  The real fix is
documentation, not a default flip.

**Where it should live.** Doc string on `attachShell` in
`_shared.mjs` naming the shadow-vs-light decision and the exact
detection heuristic (inspect the child CE — reset-default styles
mean the stylesheet didn't cross).  Landed.

**Current workaround.** `initShell(this, { shadow: false })` in the
two affected elements.  Base stylesheet is injected once at document
head with a `.cognition-light` wrapper.

## Not API-shape, but crosses the same lane

These are not adopt-lane API smells, but they clustered around the
same porting work, contributed to the "works then doesn't" feeling,
and are worth naming.  Left as-is here for reference — none of them
are cognition-side bugs to fix.

- **Vite serves an error-overlay HTML page as `text/javascript` when
  a module import 404s.**  When
  `cognition-decision.mjs` had a stale `../progress.mjs` import, the
  overlay page came back with a `js` Content-Type, so
  `customElements.define` never ran for decision, and because
  `index.mjs` re-exports decision first, ALL 14 element registrations
  cascaded to failure.  Vite issue, not ours.  Detection heuristic:
  `curl` each `/src/elements/cognition-*.mjs` URL and grep for
  `"message":`.
- **Vite HMR cache sticks after edits.**  Needed
  `rm -rf node_modules/.vite && restart` multiple times.
- **`optimizeDeps` mangles `onnxruntime-web/wasm` sibling paths.**
  Required explicit `optimizeDeps.exclude` for `onnxruntime-web`,
  `onnxruntime-web/wasm`, `onnxruntime-web/webgpu`.
- **OPFS holds state across reloads.**  Partial fetches leave empty
  bytes that survive page reload.  Addressed by the landing-page
  "Clear all model caches" button and auto-recovery in `fetchModel`,
  but the underlying state model is worth naming: OPFS is not
  session-scoped.

## Status (2026-09-30 implementation pass)

1. **Xet fetcher: refuse to succeed on zero-byte materialization** —
   LANDED.  `web/src/runtime/xet-model-fetch.js` now throws
   `configuration-invalid` with cache-clear on empty bytes at both
   the `fetchModelViaXet` and `probeModelInCache` boundaries.
   Consumer-side workarounds in `web-vela/src/elements/_shared.mjs`
   simplified accordingly.
2. **Elements shell: default to idle, opt into booting** — LANDED.
   `initShell(host, { booting: true })` for the six elements that
   fetch on connect; the other eight now start idle instead of
   perpetually reading `booting…`.
3. **JS-driver recipe for DomPatcher** — LANDED as
   `docs/vela-js-driver-recipe.md`.  The upstream diff-helper gap
   remains open; either lands there or the recipe carries JS drivers
   in the meantime.
4. **Shadow-DOM decision docstring** — LANDED on `attachShell` in
   `_shared.mjs`.  Default stays shadow; light-DOM opt-out is now
   documented with detection heuristic.

Items 1, 2, 4 close the consumer-facing surface completely.  Item 3
is the one item that still points upstream: `@wasmos/dom-patcher`
would benefit from a `computePatchSet(prev, next, version)` helper
so a JS driver doesn't reinvent the diff.  Not a blocker for the
current cognition demo — the custom-element library sidesteps the
gap — but the next JS caller of vela will hit it.

## Session evidence

Bugs discovered during the port, in rough order:

- Decision panel: `Importing a module script failed` → cascade to all
  14 elements failing to register.  (Vite overlay-as-JS.)
- Embed / Embed-E5: digest mismatch to empty-bytes signature.
- GLiNER: `num_classes 0 != labels count 4` — still open, tokenizer
  vs. Q4 model provenance.
- VLM: `run-vlm-generate-start returned false` — stderr filter in
  `web/src/runtime/speech.js` was suppressing whole blobs when any
  line matched the noise prefix; fixed to per-line filter.
- OpenCV: `Cannot set properties of null (setting 'width')` — canvas
  not in DOM when accessed.
- Speech / OpenCV: hang at `booting…` (issue #2 above).
- Pipeline graph / Flow editor: blank render (issue #4 above).

Fix commits landed on `main`:
`c3e3c842 fix(web-vela): speech + opencv show 'ready' instead of hanging at 'booting'`
`45ada234 fix(web-vela): auto-clear + retry on OPFS digest mismatch; gliner tokenizer check`
`32d83ef0 fix(web/speech): stderr filter suppresses per-line, not per-blob`
`5f1ff8ea fix(web-vela): three orthogonal bug fixes`
`4c95503f feat(web-vela): landing-page 'clear all model caches' button`

None of these should have been consumer-side work.
