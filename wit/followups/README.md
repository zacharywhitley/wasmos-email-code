# Phase 4 follow-ups

Each is a swap-at-the-seam exercise against the stable
`wasmos:browser-*` WIT contract.  None need architectural change
to the arc — they're alternative provider implementations.

## 4.1 — xterm.js stdio backend — ☑ SHIPPED

Implementation: `src/xterm-stdio.ts` exporting
`createXtermStdioBackend(term)`.  Returns a `ConsoleOptions` object
pre-wired against an xterm.js (or compatible) `Terminal` instance.
Pass straight into `createBrowserPrimitivesRegistrations({console: ...})`.

Covered by `src/__tests__/followups.test.ts` with a duck-typed
Terminal stub (write + onData).

**Seam:** `wasmos:browser/console@0.1.0`.

The default JS implementor in `@wasmos/browser-primitives`
line-buffers writes to `console.log`/`console.error`.  An
xterm.js-backed alternative sends bytes straight to an xterm
terminal element:

```js
import { createBrowserPrimitivesRegistrations } from '@wasmos/browser-primitives';
import { Terminal } from '@xterm/xterm';

const term = new Terminal();
term.open(hostDiv);
const registrations = createBrowserPrimitivesRegistrations({
    console: {
        writeStdoutRaw: (bytes) => term.write(bytes),
        writeStderrRaw: (bytes) => term.write(bytes),  // xterm has no stderr convention; interleave
        readStdin: (max) => {
            // xterm's onData callback accumulates into a queue;
            // read-stdin dequeues up to `max` bytes.  See
            // @wasmos/browser-primitives's createXtermStdio for
            // the actual queue impl (ported from wasi-plugins).
            return pendingStdinQueue.pop(max);
        },
    },
});
```

Status: pattern is proven at the `@wasmos/wasi-plugins/cli/stdio-provider`
layer (xterm wiring is already there).  Lifting it through the
wasmcm wire protocol is purely configuration — no new JS or Rust.

## 4.2 — IndexedDB `wasmos:browser-opfs` backend — ☑ SHIPPED

Implementation: `src/opfs-idb.ts` exporting
`createOpfsIdbBackend({preopens, dbName?, storeName?})`.  Each
(preopenIndex, path) tuple is one record in the object store;
writes buffer in memory while a handle is open and flush on
`close()`.  Zero new deps (uses `indexedDB` directly).

Covered by `src/__tests__/followups.test.ts` (3 tests skipped on
plain Node — run under jsdom/happy-dom for full coverage).

**Seam:** `wasmos:browser/opfs@0.1.0`.

OPFS has a browser-wide storage quota that caps model caching.
IndexedDB can grow larger but has a different API shape (keyed
blob store, no path hierarchy).  An alternative implementor
flattens paths to keys:

```js
import { createBrowserPrimitivesRegistrations } from '@wasmos/browser-primitives';
import { openDB } from 'idb';

async function createIdbBackend(opts) {
    const db = await openDB('wasmos-browser-opfs', 1, {
        upgrade(db) {
            db.createObjectStore('files');  // key = `${preopenIndex}/${path}`
        },
    });
    return {
        listPreopens: () => opts.preopens,
        async open(preopenIndex, path, write) {
            const key = `${preopenIndex}/${path}`;
            let bytes = await db.get('files', key);
            if (!bytes && !write) throw new Error('not-found');
            if (!bytes) bytes = new Uint8Array();
            return {
                read: async (offset, max) => bytes.slice(offset, offset + max),
                write: async (offset, buf) => {
                    const grown = new Uint8Array(Math.max(bytes.length, offset + buf.length));
                    grown.set(bytes);
                    grown.set(buf, offset);
                    bytes = grown;
                    await db.put('files', bytes, key);
                    return BigInt(buf.length);
                },
                stat: async () => ({ kind: 'regular-file', size: BigInt(bytes.length), mtimeNs: 0n }),
                close: async () => {},
            };
        },
    };
}

const regs = createBrowserPrimitivesRegistrations({
    opfs: { backend: await createIdbBackend({ preopens: ['/models', '/inputs'] }) },
});
```

Status: `OpfsBackend` interface already supports pluggable
backends — see `@wasmos/browser-primitives/opfs.js`.  IndexedDB
backend is a swap at construction time.

## 4.3 — `@wasmos/wasi-native` sibling

**New package:** mirrors `@wasmos/wasi-browser-*` but exports the
same wasi:*@0.2.12 interfaces off a `wasmos:native-*` primitive
set instead of `wasmos:browser-*`.

Primitive seam shape (sketch):
```
wasmos:native/console    — writeln() stdio over Node streams
wasmos:native/env        — process.env + process.argv passthrough
wasmos:native/clock      — process.hrtime.bigint + Date.now
wasmos:native/crypto     — crypto.randomBytes
wasmos:native/file       — fs.read / fs.write / fs.stat sync
wasmos:native/fetch      — node-fetch or built-in fetch
```

Then a Node host loads a `.wasm` composed with `wasi-native-*`
exactly as the browser host loads one composed with
`wasi-browser-*`.  Same component model, same JS seam layer,
same WIT contract.

Status: not implemented.  Scope is 6 WIT files + 6 Rust components
+ a Node JS seam package — essentially a second instance of the
`wasi-browser-*` arc with a different primitive set.  Enables
"compose once, run on either host" for new deployments.

## 4.4 — WIT version-range experiment — WON'T-FIX

**Original question:** can one Rust `wasi-browser-io` crate
export `wasi:io/streams` at multiple point versions (0.2.3
through 0.2.12) off the same resource definitions, so a single
composed .wasm serves older and newer app artifacts?

**Original hope:** this would unblock migrating the 7 remaining
`.adopt.wasm` panels (classify/embed/gliner/…) through the new
path without rebuilding each one against @0.2.12.

**Why it doesn't help** — two independent walls, either of which
is sufficient to close the lever:

1. **The adopt.wasm panels don't import `wasi:*@0.2.3` directly.**
   `wasm-tools component wit embed.adopt.wasm` on cognition's
   current artifacts shows they import
   `wasip2:host/primitives@0.1.0` — the wasi-rs shim's inner
   surface — plus a small set of `wasi:cli@0.2.3` terminal-*
   interfaces (which have no stdin/stdout/stderr/environment/exit
   at 0.2.3 in their component).  The guts of the adopt-wasm's
   wasi behavior sit behind `wasip2:host`, not `wasi:*`.
   Version-coverage on wasi:* exports can't satisfy a missing
   `wasip2:host/primitives` provider.  To use these panels on the
   pure WIT path they need rebuilding without the wasi-rs shim —
   at which point they're native-shape @0.2.12 artifacts anyway.

2. **Multi-version exports split resource identity.**  In the
   component model, `wasi:io/streams@0.2.3`'s `input-stream` is a
   different type from `wasi:io/streams@0.2.12`'s `input-stream`,
   even when their WIT structure is byte-equal — the version is
   part of the type identity.  A fs component that produces a
   `@0.2.3` stream can't hand it to a consumer that wants `@0.2.12`
   or vice versa.  The multi-export component would be internally
   split too: it would need two separate resource-table
   backing-stores and conversion shims.  That erodes the
   simplicity the arc exists to deliver.

**Resolution.** Phase 3.2's 7 remaining panels (classify, embed,
embed-e5, gliner, speech, llama-webgpu, vlm) migrate through the
same native-shape treatment detect/segment/ocr received in
Phase 3.1/3.3: each capability's substrate pipeline rebuilds to a
`.composed.wasm` that imports `wasi:*@0.2.12`, then runs through
`wac compose` against the wasi-browser-* set.  No version-range
cleverness; just per-capability rebuilds.

## Scope split

4.1 and 4.2 are configuration exercises (no new build).  4.3 is a
new-arc-sized piece of work.  4.4 is a 1-session research spike
whose outcome gates the 7 remaining Phase 3.2 panel migrations.

Natural priority:
1. ~~**4.1 / 4.2**~~ — shipped (see sections).
2. **4.3** — new-deployment work; comes when there's a Node-host consumer.
3. ~~**4.4**~~ — closed as won't-fix (see section).  Phase 3.2's
   remaining panels migrate through per-capability native-shape
   rebuilds, not through a dual-version wasi-browser-* export.
