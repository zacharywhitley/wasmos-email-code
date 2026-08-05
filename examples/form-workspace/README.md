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

- `crates/wasmos-form-workspace-component/` — a Vela component in the
  same split-directory shape as `wasmos-task-list-component`. The
  capsule owns `{ name, email, message, category, subscribe }` and
  exports `wasmos:ui/reactive-view`. Commands:
  - `set-name`, `set-email`, `set-message` (text payload)
  - `set-category` (text payload, validated against
    `{general, billing, support}`)
  - `set-subscribe` (boolean payload)
  - `hydrate` (`bytes` payload; replaces state; emits `SetProperty`
    patches for every field so the DOM catches up in one batch)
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

- **No wasm-continuity substrate.** The "envelope" is a plain JSON
  document written by the capsule. There's no `FenceGuard`, no
  `Substrate::checkpoint`, no integrity digest. `wasm-continuity`'s
  `wasm-continuity-example-form-recovery` crate has all of that, but it
  targets the `wasm-continuity:form-recovery/form` WIT world — a
  separate `workload` world unrelated to `wasmos:ui/reactive-view`.
  Composing a component that exports BOTH worlds (so it can be a Vela
  UI provider AND a substrate-managed workload) needs a shared
  scaffold neither project ships today. Follow-up: either fold a
  `workload`-export into the form-workspace component (single component
  exports both worlds; wasm-cm cross-world support needs a look), or
  ship a runtime-guest-side adapter that lets one component own state
  under both surfaces.
- **No real freeze.** The browser's freeze reads the DOM's envelope
  element (which the capsule keeps current on every command) and
  writes those bytes to IndexedDB. The capsule's in-memory state is
  unchanged; a "cold restart" (page navigation, tab close+reopen)
  reboots the runtime-guest and loses in-guest state. Restore
  rebuilds it from the envelope. A proper freeze would emit a
  `ContinuityEnvelope` covering the wasm heap, not just the logical
  form state — see `examples/continuity-browser/` for that shape on
  the counter workload.
- **No SSR.** The task-list example demonstrates the D-008 SSR+hydrate
  round-trip; this example is intentionally client-only. Adding SSR is
  mechanical (copy the task-list vite plugin, thread the mount HTML
  through `wasmos-ui-ssr-render-cli`) but would multiply the diffs a
  reviewer has to hold in their head to see the freeze/restore story.
- **No debouncing.** Every keystroke fires one command. The
  reactive-view protocol has `idempotency-key`, so retries are safe,
  but real forms would probably coalesce multi-char bursts into a
  single command per field per RAF.

## Envelope wire format

Version 1, plain UTF-8 JSON:

```json
{"v":1,"name":"Alice","email":"a@example.com","message":"…","category":"support","subscribe":true}
```

Written by the capsule on every command; read by the browser at freeze
time by grabbing the `[data-testid="envelope-json"]` element's
`textContent`. Small enough that a JSON writer/reader lives directly in
the component's `src/lib.rs` — pulling in `serde_json` for this payload
would blow past the budget.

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
