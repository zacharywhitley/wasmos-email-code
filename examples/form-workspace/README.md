# form-workspace — Phase 3 Vela-native showcase

A small multi-field form whose entire lifecycle rides on Vela's existing
plumbing: a capsule owns state, the browser drives per-keystroke
commands, and freeze/restore round-trips envelope bytes through
IndexedDB. It's the "applications resume execution rather than
reconstruct it" story from `docs/vision-elena-wasmos.md`, executed
against the plumbing that shipped in Phase 2.

Run it:

```
just example-form-workspace     # http://127.0.0.1:5192/
```

Try it:

1. Fill out a few fields.
2. Watch the JSON envelope under the form update on every keystroke.
3. Click **Freeze &amp; close session** — the mount clears and the
   envelope lands in IndexedDB.
4. Reload the tab. On boot, the page notices there's an envelope keyed
   by the same session id, dispatches a `hydrate` command with those
   bytes, and every field re-populates without any client-side state
   management.
5. Click **Restore latest envelope** to do the same round-trip
   explicitly (useful for demoing without the reload).

## Shape shipped

- `crates/wasmos-form-workspace-component/` — a Vela component that
  exports BOTH `wasmos:ui/reactive-view` AND
  `wasmos:continuity/freeze-restore` via the D-010 bridge world
  (`elena-wasm:worlds/browser-ui-continuity`). The capsule owns
  `{ name, email, message, category, subscribe, workload_id,
  generation }` and drives both surfaces off one canonical
  `RefCell<FormState>` — see D-010 in
  [`docs/decisions.md`](../../docs/decisions.md) for the shared-state
  invariant. Commands:
  - `set-name`, `set-email`, `set-message` (text payload)
  - `set-category` (text payload, validated against
    `{general, billing, support}`)
  - `set-subscribe` (boolean payload)
  - `hydrate` (`bytes` payload; verifies the envelope's blake3
    integrity, adopts the envelope's `workload_id`, advances
    `generation` to `source_generation.next()`, and emits
    `SetProperty` patches for every field so the DOM catches up in
    one batch). The underlying decode lives in
    `wasmos_vela_substrate::restore`. Also reachable via the
    `wasmos:continuity/freeze-restore` WIT export's `restore()` for
    non-browser callers.
- `examples/form-workspace/` — Vite dev server (port 5192) plus:
  - A session-id chip in the corner. The id is a `crypto.randomUUID()`
    persisted in `sessionStorage["wasmos-form-workspace:session-id"]`
    — identity bootstrap, NOT data storage.
  - IndexedDB layout: database `wasmos-form-workspace`, object store
    `envelopes`, records shaped `{ sessionId, bytes: Uint8Array,
    createdAt: number }` keyed by `sessionId`.
  - On boot, if IndexedDB has an envelope for the current session id,
    the page auto-dispatches `hydrate` before ever handing the user a
    typing prompt.
- `tests/browser/form-workspace.spec.ts` — one Playwright spec covering
  the golden path (fill → freeze → restore → fields come back). The
  suite intentionally stops at "golden path passes"; harder scenarios
  (concurrent sessions, envelope truncation, mid-freeze crash) are
  future work.

## What this DOESN'T yet demonstrate

Every one of these is deliberate — the point of this example is the
composition shape, not the substrate story:

- **No SSR.** The task-list example demonstrates the D-008 SSR+hydrate
  round-trip; this example is intentionally client-only. Adding SSR is
  mechanical (copy the task-list vite plugin, thread the mount HTML
  through `wasmos-ui-ssr-render-cli`) but would multiply the diffs a
  reviewer has to hold in their head to see the freeze/restore story.
- **No debouncing.** Every keystroke fires one command. The
  reactive-view protocol has `idempotency-key`, so retries are safe,
  but real forms would probably coalesce multi-char bursts into a
  single command per field per RAF.
- **No freeze of the wasm heap.** The envelope covers the workload's
  logical state (the form fields plus the D-010 substrate identity —
  see below). It does NOT cover the wasm heap, the reactive-view's
  patch-stream cursor, or in-flight side effects. A proper heap-level
  freeze would use `wasm-continuity`'s `Substrate::begin_freeze` at
  the runtime-guest layer — see `examples/continuity-browser/` for
  that shape on the counter workload.
- **SDK doesn't yet drive the freeze-restore WIT surface directly.**
  The component exports `wasmos:continuity/freeze-restore` (see D-010),
  but `@wasmos/sdk` still only knows how to drive
  `wasmos:ui/reactive-view`. The browser page reads envelope bytes by
  scraping the DOM node (kept fresh by the guest on every command) and
  drives hydrate through the reactive-view `command()` path with the
  bytes as payload. When the SDK grows a second-world driver, the
  page can call the WIT `freeze()` / `restore()` exports directly
  and drop the DOM detour.

## Envelope wire format

The envelope is now a `wasm-continuity::ContinuityEnvelope`, sealed
into canonical JSON by `wasmos_vela_substrate::freeze` — a blake3
integrity digest sits over a sorted-key body carrying:

- `workload_id` — a stable UUID identifying this instance across
  freeze/restore boundaries.
- `source_generation` — advances by one on every successful restore.
- `component` — name + version + digest of the guest wasm.
- `logical_state.bytes` — the form fields (`name`, `email`, `message`,
  `category`, `subscribe`) serialized as JSON.
- `integrity` — `Blake3(<32 hex bytes>)` over the canonical body.

Bytes are byte-identical to what `wasm-continuity`'s own
`Substrate::begin_freeze` produces for the same logical state, so a
native `cross_process_restore` peer can consume this browser's
freeze output and vice versa. See D-010 in
[`docs/decisions.md`](../../docs/decisions.md) for the full
composition rationale and the shared-state invariant.

The DOM node `[data-testid="envelope-json"]` holds the raw canonical
JSON of the envelope — the browser reads its `textContent`,
UTF-8-encodes to bytes, and hands them to IndexedDB. See the "SDK
doesn't yet drive the freeze-restore WIT surface" note above for
why the DOM detour still exists.

## Session-id lifecycle

- Fresh tab: `sessionStorage[SESSION_STORAGE_KEY]` is empty → a new
  UUIDv4 is minted → written to `sessionStorage` → used as
  `mount-request.instance-name` and as the IndexedDB key.
- Reload the same tab: `sessionStorage` survives → the same UUID is
  reused → the capsule (a fresh instance because the runtime-guest is
  fresh) sees the name and mints a fresh state under it → the boot
  path notices there's an envelope for this id in IndexedDB and
  hydrates.
- New tab: fresh `sessionStorage` → fresh UUID → the IndexedDB store
  has no envelope for this id → the form starts empty. Two tabs are
  independent workspaces.
- **Clear IndexedDB** button: deletes the record for the current
  session id only.

## Places the shape hurts

- `hydrate` is a plain command — the guest can't tell the difference
  between a `hydrate` from the browser at boot and a `hydrate` from a
  user pasting an envelope. Fine for the demo; a real substrate would
  gate this behind a capability.
- The envelope element is a live DOM node. If a nefarious script on
  the page ran between `command` and `freeze`, it could rewrite the
  textContent. Not a real concern in this example (nothing untrusted
  is loaded), but it's a note for anyone reusing the pattern outside a
  same-origin context.
- `set-property` on `selectedIndex` is a landmine right now: WIT `s64`
  crosses the JS boundary as `BigInt`, and assigning a BigInt to a
  numeric DOM property throws (`Cannot convert a BigInt to a number`)
  which poisons the whole patcher. The component sidesteps this by
  only ever emitting `set-property` for `.value` on the `<select>`
  (assigning a matching option's value updates `selectedIndex` for
  free); a proper fix belongs in `packages/dom-patcher/src/validate.ts`
  where `coercePropertyValue` should downcast `integer` cases to
  `Number` when the target property is numeric.
