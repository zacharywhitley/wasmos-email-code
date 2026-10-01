# Phase 4 follow-ups

Each is a swap-at-the-seam exercise against the stable
`wasmos:browser-*` WIT contract.  None need architectural change
to the arc — they're alternative provider implementations.

## 4.1 — xterm.js stdio backend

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

## 4.2 — IndexedDB `wasmos:browser-opfs` backend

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

## 4.4 — WIT version-range experiment

**Question:** can one Rust `wasi-browser-io` crate export
`wasi:io/streams` at multiple point versions (0.2.3 through
0.2.12) off the same resource definitions, so a single composed
.wasm serves older and newer app artifacts?

Hypothesis: if the WIT structure of wasi:io/streams is byte-equal
across the 0.2.x range (and WASI promises this within a 0.2.x
line), then yes — the Rust component declares exports at every
version it covers and the composer resolves against whichever
version the app imports.

Experiment:
```wit
world io {
    import wasmos:browser/console@0.1.0;
    export wasi:io/streams@0.2.3;
    export wasi:io/streams@0.2.4;
    export wasi:io/streams@0.2.5;
    ...
    export wasi:io/streams@0.2.12;
}
```

Build + `wasm-tools component wit` to verify the resulting
component declares all exports.  Then compose against a `@0.2.3`
app and verify validation passes.

Status: not run.  Would unblock migrating the `.adopt.wasm`
panels (classify/embed/gliner/…) through the new path without
rebuilding each one against @0.2.12.

## Scope split

4.1 and 4.2 are configuration exercises (no new build).  4.3 is a
new-arc-sized piece of work.  4.4 is a 1-session research spike
whose outcome gates the 7 remaining Phase 3.2 panel migrations.

Natural priority:
1. **4.4 first** — if the version-range experiment works, 7 of
   the deferred panels light up without rebuilds.
2. **4.1 / 4.2** — anytime a consumer asks for them; a few
   hours each.
3. **4.3** — new-deployment work; comes when there's a Node-host
   consumer.
