# reactive-cross-tab

Two-tab manual test for the [`syncAcrossDocuments`](../../packages/reactive/README.md#cross-document-cell-sync)
helper shipped as part of D-014 Phase-2 on `@vela/reactive`.

## What it demonstrates

A single shared reactive cell (`sharedNote`) whose value round-trips
through a `BroadcastChannel` between every tab open on the same
origin. Typing into either tab's `<input>` updates the other tab's
`#echo` output and history log within a few milliseconds.

The whole reactive-and-sync wiring is ~30 lines of JS on top of a
static HTML page. Removing the script leaves a working (non-syncing)
`<input>`.

## Run it

```sh
pnpm -F @vela/reactive build
pnpm -F @vela-examples/reactive-cross-tab dev
```

Then:

1. Open <http://localhost:5311/> in a browser tab.
2. Open the same URL in a SECOND tab (or in a different window of
   the same browser — as long as it's the same origin,
   BroadcastChannel reaches it).
3. Type into either tab's input.
4. Observe: the other tab's `#echo` and history log update in real
   time. The BroadcastChannel used is named
   `vela:reactive:sync:sharedNote` — you can watch traffic on it
   from the browser's DevTools "Application" pane if you want.

## What to look at

- **`src/main.mjs`** — 30 lines wiring the shared cell, the local
  input pipeline (`eventCell` → `effect` → `sharedNote.set`), the
  reflection pipeline (`derive` writing the shared cell back into
  `#note` for remote-originated updates), and the one-line
  `syncAcrossDocuments("sharedNote")` call.
- **`index.html`** — a plain form; the reactive wiring is entirely
  additive.

## Why the manual-test framing

Cross-tab behavior is inherently multi-context — a headless test
harness would need to launch two browser contexts and coordinate
message passing, which is disproportionate for a demo whose purpose
is to communicate the shape of the feature. The vitest suite for
`syncAcrossDocuments` uses paired mock BroadcastChannels
(`packages/reactive/src/cross-doc.test.ts`) to cover the same
semantics automatically; this example is the human-visible
counterpart.
