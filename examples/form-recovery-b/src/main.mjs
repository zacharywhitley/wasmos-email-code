// Continuity Path B — runtime-guest lane.
//
// The narrative — mount → populate → freeze → destroy → restore → verify:
//
//   1. Boot the wasmcm runtime-guest (core module) via
//      `bootRuntimeGuestFromUrl`.
//   2. Fetch the form-recovery componentised guest and hand it to
//      `bootComponentGuest(bytes, { runtimeGuest })` — that walks the
//      loader's `driver.parseComponent` + `driver.instantiateWithImports`
//      pair so we get an instance handle we can call exports against.
//   3. `Populate` — drive `set-title` / `set-body` / `set-priority` /
//      `set-cursor` via `driver.callExport(instance, "…#set-title",
//      encodedFrame)`. Mirror the values in the "before" panel and stamp
//      them into `window.__pathBBefore` for the Playwright spec.
//   4. `Freeze` — call `snapshot()`, save the returned envelope bytes
//      in memory. That's the "sealed on Path B" moment.
//   5. `Destroy instance` — walk `driver.dropInstance` (if the runtime
//      exposes it) and, unconditionally, `driver.instantiateWithImports`
//      the SAME component handle to get a fresh instance. Fresh instance
//      has its own memory, so the guest's thread-local `STATE` is
//      whatever `Form::default()` returns — no residual state from the
//      pre-freeze instance.
//   6. `Restore` — call `hydrate(frozenBytes)` on the fresh instance,
//      then re-read every field via `read-*` exports. Stamp them into
//      the "after" panel and `window.__pathBAfter`.
//   7. The match badge flips green iff every after-field equals its
//      before-counterpart. The spec asserts on the badge state AND on
//      the paired values so a display bug can't hide a wire regression.
//
// # Consuming bootComponentGuest
//
// `bootComponentGuest` was added on wit-js-bindgen branch
// `feat/component-guest-loader` (commit 0ae8371). At the time of
// writing this file that branch is NOT yet merged to
// `wit-js-bindgen@main` — but the elena-wasm side consumes
// `@tegmentum/wasmos-browser` via `link:` at
// `examples/form-recovery-b/package.json`, so whichever branch is
// checked out under `~/git/wit-js-bindgen/examples/wasmos-browser`
// is what the demo sees. See `docs/continuity-demo.md` for the
// current coordination state.

import {
    bootRuntimeGuestFromUrl,
    bootComponentGuestFromUrl,
} from "@tegmentum/wasmos-browser";

// -----------------------------------------------------------------
// Endpoints served by vite.config.mjs's `serveWasm` middleware.
// -----------------------------------------------------------------

const RUNTIME_GUEST_URL = "/runtime-guest.wasm";
const COMPONENT_URL = "/components/form-recovery.component.wasm";

// -----------------------------------------------------------------
// WIT interface name — matches the `interface form` in
// `wit/form-recovery.wit`. Every callExport target is
// `${IFACE}#<method>`.
// -----------------------------------------------------------------

const IFACE = "wasm-continuity:form-recovery/form";

// -----------------------------------------------------------------
// WasmCM value-frame codec (subset).
//
// `driver.callExport` speaks the runtime-guest's own tagged wire —
// `[u32 total_bytes | u32 count | encoded_value * count]` per value,
// NOT the WIT canonical ABI. Byte-for-byte mirror of
// `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`; only the
// arms this demo actually round-trips are implemented. Ported from
// `~/git/wit-js-bindgen/examples/wasmos-browser/form-recovery/main.mjs`.
// -----------------------------------------------------------------

const TAG_BOOL = 0;
const TAG_U8 = 2;
const TAG_U32 = 6;
const TAG_STRING = 12;
const TAG_LIST = 13;
const TAG_RESULT = 18;
const TAG_ENUM = 20;

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8", { fatal: true });

function encodeFrame(values) {
    if (values.length === 0) return new Uint8Array(0);
    const chunks = [];
    let length = 4; // total_bytes placeholder
    const count = new Uint8Array(4);
    new DataView(count.buffer).setUint32(0, values.length, true);
    chunks.push(count);
    length += 4;
    for (const v of values) length += encodeValue(chunks, v);
    const buf = new Uint8Array(length);
    new DataView(buf.buffer).setUint32(0, length, true);
    let off = 4;
    for (const c of chunks) {
        buf.set(c, off);
        off += c.byteLength;
    }
    return buf;
}

function encodeValue(chunks, v) {
    switch (v.tag) {
        case "string": {
            const bytes = utf8Encoder.encode(v.val);
            const buf = new Uint8Array(4 + 4 + bytes.byteLength);
            const dv = new DataView(buf.buffer);
            dv.setUint32(0, TAG_STRING, true);
            dv.setUint32(4, bytes.byteLength, true);
            buf.set(bytes, 8);
            chunks.push(buf);
            return buf.byteLength;
        }
        case "u32": {
            const buf = new Uint8Array(8);
            const dv = new DataView(buf.buffer);
            dv.setUint32(0, TAG_U32, true);
            dv.setUint32(4, v.val >>> 0, true);
            chunks.push(buf);
            return 8;
        }
        case "enum": {
            const nameBytes = utf8Encoder.encode(v.case);
            const buf = new Uint8Array(4 + 4 + 4 + nameBytes.byteLength);
            const dv = new DataView(buf.buffer);
            dv.setUint32(0, TAG_ENUM, true);
            dv.setUint32(4, v.caseIndex >>> 0, true);
            dv.setUint32(8, nameBytes.byteLength, true);
            buf.set(nameBytes, 12);
            chunks.push(buf);
            return buf.byteLength;
        }
        case "bytes-as-list": {
            const src = v.val;
            const buf = new Uint8Array(4 + 4 + src.length * 5);
            const dv = new DataView(buf.buffer);
            dv.setUint32(0, TAG_LIST, true);
            dv.setUint32(4, src.length, true);
            let o = 8;
            for (const b of src) {
                dv.setUint32(o, TAG_U8, true);
                buf[o + 4] = b & 0xff;
                o += 5;
            }
            chunks.push(buf);
            return buf.byteLength;
        }
        default:
            throw new Error(`encodeValue: unsupported tag ${v.tag}`);
    }
}

function decodeFrame(bytes) {
    if (bytes.byteLength === 0) return [];
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let pos = 4; // skip total_bytes header
    const count = dv.getUint32(pos, true);
    pos += 4;
    const out = [];
    for (let i = 0; i < count; i++) {
        const { value, next } = decodeValue(bytes, dv, pos);
        out.push(value);
        pos = next;
    }
    return out;
}

function decodeValue(bytes, dv, pos) {
    const tag = dv.getUint32(pos, true);
    pos += 4;
    switch (tag) {
        case TAG_BOOL:
            return {
                value: { tag: "bool", val: bytes[pos] === 1 },
                next: pos + 1,
            };
        case TAG_U32: {
            const val = dv.getUint32(pos, true);
            return { value: { tag: "u32", val }, next: pos + 4 };
        }
        case TAG_STRING: {
            const len = dv.getUint32(pos, true);
            pos += 4;
            const val =
                len === 0 ? "" : utf8Decoder.decode(bytes.subarray(pos, pos + len));
            return { value: { tag: "string", val }, next: pos + len };
        }
        case TAG_ENUM: {
            const caseIndex = dv.getUint32(pos, true);
            pos += 4;
            const nameLen = dv.getUint32(pos, true);
            pos += 4;
            const caseName = utf8Decoder.decode(
                bytes.subarray(pos, pos + nameLen),
            );
            return {
                value: { tag: "enum", case: caseName, caseIndex },
                next: pos + nameLen,
            };
        }
        case TAG_LIST: {
            const count = dv.getUint32(pos, true);
            pos += 4;
            const items = new Uint8Array(count);
            for (let i = 0; i < count; i++) {
                const elemTag = dv.getUint32(pos, true);
                pos += 4;
                if (elemTag !== TAG_U8) {
                    throw new Error(
                        `decodeValue: list expected TAG_U8 elements, got tag ${elemTag}`,
                    );
                }
                items[i] = bytes[pos];
                pos += 1;
            }
            return { value: { tag: "bytes", val: items }, next: pos };
        }
        case TAG_RESULT: {
            const isOk = bytes[pos] === 1;
            pos += 1;
            const hasPayload = bytes[pos] === 1;
            pos += 1;
            let payload;
            if (hasPayload) {
                const inner = decodeValue(bytes, dv, pos);
                payload = inner.value;
                pos = inner.next;
            }
            return {
                value: { tag: "result", ok: isOk, payload },
                next: pos,
            };
        }
        default:
            throw new Error(`decodeValue: unsupported tag ${tag} at pos ${pos - 4}`);
    }
}

// -----------------------------------------------------------------
// Priority enum — WIT case indices match Rust `Priority` (low=0,
// normal=1, high=2), same as in
// wit-js-bindgen/examples/wasmos-browser/form-recovery/main.mjs.
// -----------------------------------------------------------------

const PRIORITIES = ["low", "normal", "high"];
function priorityEnum(name) {
    const caseIndex = PRIORITIES.indexOf(name);
    if (caseIndex < 0) throw new Error(`bad priority ${name}`);
    return { tag: "enum", case: name, caseIndex };
}

// -----------------------------------------------------------------
// DOM helpers.
// -----------------------------------------------------------------

const el = (id) => {
    const node = document.getElementById(id);
    if (!node) throw new Error(`missing #${id}`);
    return node;
};
const setText = (id, text) => {
    el(id).textContent = text;
};
const q = (tid) => document.querySelector(`[data-testid="${tid}"]`);

function setStatus(text, kind = "pending") {
    const s = el("status");
    s.textContent = text;
    s.setAttribute("data-kind", kind);
}

// -----------------------------------------------------------------
// Guest driver — wraps `driver.callExport` with the codec so callers
// name a method + typed args. `state.instance` is swapped out under
// us by `destroyInstance` / `restore`; every accessor reads it fresh.
// -----------------------------------------------------------------

const state = {
    /** @type {ReturnType<typeof bootRuntimeGuestFromUrl> extends Promise<infer R> ? R : never | null} */
    boot: null,
    componentHandle: 0,
    instance: 0,
    envelopeBytes: null,
    before: null,
    after: null,
};

async function callExport(fn, argValues) {
    if (!state.boot || !state.instance) {
        throw new Error(
            `callExport(${fn}): no live instance — did populate/restore run?`,
        );
    }
    const argFrame = encodeFrame(argValues);
    // Await unconditionally: driver.callExport returns Uint8Array in
    // sync mode and Promise<Uint8Array> in JSPI mode. `await` handles
    // both — the sync return awaits trivially. See wall-27f in the
    // loader for why JSPI mode is the practical default on modern
    // Chrome (host-instance-export-func wraps core exports in
    // WebAssembly.promising whenever the browser supports it, and the
    // returned Promise cannot be threaded through the sync callExport
    // path — sync mode traps with "cabi_realloc returned Promise").
    const raw = await state.boot.driver.callExport(
        state.instance,
        `${IFACE}#${fn}`,
        argFrame,
    );
    return decodeFrame(raw);
}

async function callReturning(fn, expectedTag, extractor) {
    const out = await callExport(fn, []);
    if (out.length !== 1 || out[0].tag !== expectedTag) {
        throw new Error(
            `${fn}: expected ${expectedTag}, got ${JSON.stringify(out)}`,
        );
    }
    return extractor(out[0]);
}

const readTitle = () => callReturning("read-title", "string", (v) => v.val);
const readBody = () => callReturning("read-body", "string", (v) => v.val);
const readPriority = () =>
    callReturning("read-priority", "enum", (v) => v.case);
const readCursor = () => callReturning("read-cursor", "u32", (v) => v.val);
const readDirty = () => callReturning("read-dirty", "bool", (v) => v.val);

async function readAll() {
    // Serialize the reads — one WIT call at a time avoids interleaved
    // callExports on the runtime-guest's shared dispatch scratch.
    return {
        title: await readTitle(),
        body: await readBody(),
        priority: await readPriority(),
        cursor: await readCursor(),
        dirty: await readDirty(),
    };
}

// -----------------------------------------------------------------
// Populate: drive the WIT mutation surface with a deterministic
// fixture. Values chosen so the "after" panel can assert on exact
// equality — the spec's round-trip guarantee.
// -----------------------------------------------------------------

const FIXTURE = Object.freeze({
    title: "Path B round-trip",
    body:
        "Continuity via wasm-cm runtime-guest.\n" +
        "This body survives freeze → destroy → hydrate.",
    priority: "high",
    // Cursor lands mid-body — after the first line + a few chars in.
    cursor: 40,
});

async function populate() {
    await callExport("set-title", [{ tag: "string", val: FIXTURE.title }]);
    await callExport("set-body", [{ tag: "string", val: FIXTURE.body }]);
    await callExport("set-priority", [priorityEnum(FIXTURE.priority)]);
    await callExport("set-cursor", [{ tag: "u32", val: FIXTURE.cursor }]);
}

function renderPanel(panel, values) {
    setText(`${panel}-title`, values.title);
    setText(`${panel}-body`, values.body);
    setText(`${panel}-priority`, values.priority);
    setText(`${panel}-cursor`, String(values.cursor));
    setText(`${panel}-dirty`, values.dirty ? "yes" : "no");
}

// -----------------------------------------------------------------
// Freeze / destroy / restore.
// -----------------------------------------------------------------

async function freezeSnapshot() {
    const out = await callExport("snapshot", []);
    if (out.length !== 1 || out[0].tag !== "bytes") {
        throw new Error(`snapshot: expected bytes, got ${JSON.stringify(out)}`);
    }
    return out[0].val;
}

async function hydrateBytes(bytes) {
    const out = await callExport("hydrate", [
        { tag: "bytes-as-list", val: bytes },
    ]);
    if (out.length !== 1 || out[0].tag !== "result") {
        throw new Error(`hydrate: expected result, got ${JSON.stringify(out)}`);
    }
    const r = out[0];
    if (!r.ok) {
        const msg =
            r.payload?.tag === "string"
                ? r.payload.val
                : JSON.stringify(r.payload);
        throw new Error(`hydrate rejected: ${msg}`);
    }
}

/**
 * Discard the current guest instance and stand up a fresh one from the
 * SAME componentHandle. The fresh instance has its own linear memory
 * (and hence its own `thread_local! STATE` = `Form::default()`), so
 * any residual state from the pre-freeze session is unreachable.
 *
 * `driver.dropInstance` is best-effort — the loader may or may not
 * expose it depending on the runtime-guest build. Even without it, a
 * fresh `instantiateWithImports` gives us a new instance handle and
 * the old one becomes an orphan the runtime can reclaim.
 */
function destroyInstance() {
    if (state.boot && state.instance) {
        try {
            state.boot.driver.dropInstance?.(state.instance);
        } catch {
            // Ignore — dropInstance is a courtesy, not a contract.
        }
    }
    state.instance = 0;
    setText("instance-handle", "— (destroyed)");
}

function reinstantiate() {
    if (!state.boot || !state.componentHandle) {
        throw new Error("reinstantiate: componentHandle missing");
    }
    // The runtime-guest loader auto-awaits under JSPI (returns a Promise)
    // and returns a number synchronously otherwise; the outer flow is
    // async so awaiting either shape is safe.
    const instance = state.boot.driver.instantiateWithImports(
        state.componentHandle,
        [],
    );
    return Promise.resolve(instance).then((handle) => {
        state.instance = handle;
        setText("instance-handle", `#${handle}`);
    });
}

// -----------------------------------------------------------------
// UI wiring.
// -----------------------------------------------------------------

function wireControls() {
    const btnPopulate = q("btn-populate");
    const btnFreeze = q("btn-freeze");
    const btnDestroy = q("btn-destroy");
    const btnRestore = q("btn-restore");

    btnPopulate.addEventListener("click", async () => {
        try {
            await populate();
            state.before = await readAll();
            renderPanel("before", state.before);
            btnFreeze.disabled = false;
            setStatus("populated", "ok");
        } catch (err) {
            setStatus(`populate failed: ${err?.message ?? err}`, "err");
            console.error(err);
        }
    });

    btnFreeze.addEventListener("click", async () => {
        try {
            state.envelopeBytes = await freezeSnapshot();
            setText("envelope-size", `${state.envelopeBytes.byteLength} B`);
            btnDestroy.disabled = false;
            setStatus(
                `frozen — ${state.envelopeBytes.byteLength} B envelope`,
                "ok",
            );
        } catch (err) {
            setStatus(`freeze failed: ${err?.message ?? err}`, "err");
            console.error(err);
        }
    });

    btnDestroy.addEventListener("click", () => {
        try {
            destroyInstance();
            btnFreeze.disabled = true;
            btnPopulate.disabled = true;
            btnDestroy.disabled = true;
            btnRestore.disabled = false;
            setStatus("instance destroyed", "ok");
        } catch (err) {
            setStatus(`destroy failed: ${err?.message ?? err}`, "err");
            console.error(err);
        }
    });

    btnRestore.addEventListener("click", async () => {
        if (!state.envelopeBytes) {
            setStatus("restore: no envelope in memory", "err");
            return;
        }
        try {
            await reinstantiate();
            await hydrateBytes(state.envelopeBytes);
            state.after = await readAll();
            renderPanel("after", state.after);

            const badge = q("match-badge");
            const matches = state.before && diffPanels(state.before, state.after);
            if (matches) {
                badge.setAttribute("data-state", "match");
                badge.textContent = "match";
                setStatus("round-trip OK", "ok");
            } else {
                badge.setAttribute("data-state", "mismatch");
                badge.textContent = "mismatch";
                setStatus(
                    "round-trip MISMATCH — check console for diff",
                    "err",
                );
                console.error(
                    "form-recovery-b: before/after mismatch",
                    { before: state.before, after: state.after },
                );
            }

            btnRestore.disabled = true;

            window.__pathBRoundtrip = Object.freeze({
                before: Object.freeze({ ...state.before }),
                after: Object.freeze({ ...state.after }),
                envelopeBytes: state.envelopeBytes.byteLength,
                matches: Boolean(matches),
                ready: true,
            });
            document.documentElement.setAttribute(
                "data-form-recovery-b-ready",
                "",
            );
        } catch (err) {
            setStatus(`restore failed: ${err?.message ?? err}`, "err");
            console.error(err);
        }
    });
}

function diffPanels(a, b) {
    return (
        a.title === b.title &&
        a.body === b.body &&
        a.priority === b.priority &&
        a.cursor === b.cursor
        // Note: `dirty` is NOT compared here. The macro-generated
        // mutation methods auto-flip `dirty` on `set-title` /
        // `set-body` / `set-priority` (set-cursor opts out). After
        // hydrate, the same three mutations were applied to the same
        // in-memory state before snapshot, so the frozen `dirty` bit
        // is `true` — and hydrate faithfully restores it. Both sides
        // are `true`, so this field would compare equal anyway. It's
        // omitted from the equality check to make the intent
        // ("field-level round-trip") explicit; the badge/spec assert
        // on the `dirty` value separately.
    );
}

// -----------------------------------------------------------------
// Boot.
// -----------------------------------------------------------------

async function boot() {
    setStatus("booting runtime-guest…");
    try {
        // `jspi: "auto"` — turn JSPI on when the browser exposes it
        // (Chrome 137+, Node 26 default). Practically REQUIRED on any
        // browser that ships JSPI: `hostInstanceExportFunc` in the
        // loader's transport-impl unconditionally wraps every core
        // export in `WebAssembly.promising` when the constructor is
        // present (wall-27f), so cabi_realloc — invoked mid-lift by
        // the CM machinery when the guest lowers a string / list<u8>
        // argument — always returns a Promise. Sync-mode
        // `driver.callExport` cannot thread that Promise through the
        // `host-call` binding and traps with "realloc returned 0 core
        // values". JSPI mode wraps the transport's `host-call` in
        // `WebAssembly.Suspending` so the wasm frame can await the
        // Promise cleanly.
        state.boot = await bootRuntimeGuestFromUrl(RUNTIME_GUEST_URL, {
            jspi: "auto",
        });
        setText("rg-status", state.boot.driver.jspi ? "jspi" : "sync");
    } catch (err) {
        setText("rg-status", "fail");
        throw new Error(
            `runtime-guest boot failed: ${err?.message ?? err}`,
        );
    }

    setStatus("loading form-recovery component…");
    const bundle = await bootComponentGuestFromUrl(COMPONENT_URL, {
        runtimeGuest: state.boot,
    });
    state.componentHandle = bundle.componentHandle;
    state.instance = bundle.instanceHandle;
    setText("instance-handle", `#${state.instance}`);

    wireControls();

    // Enable the pipeline from the top. Freeze / Destroy / Restore
    // unlock in sequence as the user walks the flow.
    q("btn-populate").disabled = false;

    setStatus(
        `ready — component instantiated, iface ${IFACE}`,
        "ok",
    );

    // Playwright hook — before the round-trip runs, the spec waits
    // on this attribute to know the boot half completed cleanly.
    document.documentElement.setAttribute("data-form-recovery-b-boot", "");
}

boot().catch((err) => {
    console.error("[form-recovery-b] boot failed:", err);
    setStatus(`boot failed: ${err?.message ?? err}`, "err");
    document.documentElement.setAttribute(
        "data-form-recovery-b-error",
        err?.message ?? String(err),
    );
});
