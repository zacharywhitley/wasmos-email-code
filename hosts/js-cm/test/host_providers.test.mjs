// Holdout-3.5 memory-mode wiring — JS-cm side.
//
// Cross-lane parity with `runtime_state::tests` in
// `crates/wasmcm-runtime-guest/src/runtime_state.rs`:
//   * provider_with_attach_memory_populates_host_callback_memory
//   * provider_without_attach_memory_falls_back_to_none
//   * attach_memory_on_unknown_handle_returns_false

import { test } from "node:test";
import assert from "node:assert/strict";

import {
    createHostProvider,
    createProviderRegistry,
    normalizeMemoryContext,
    STRING_ENCODINGS,
} from "../src/host_providers.mjs";
import { createTransport } from "../src/transport.mjs";

// ---------------------------------------------------------------------------
// createHostProvider — constructor + validation
// ---------------------------------------------------------------------------

test("createHostProvider returns a slot with memory: null", () => {
    const p = createHostProvider("wasip2:host/primitives@0.1.0", 3);
    assert.equal(p.interfaceName, "wasip2:host/primitives@0.1.0");
    assert.equal(p.numFuncs, 3);
    assert.equal(p.memory, null);
    assert.equal(typeof p.attachMemory, "function");
});

test("createHostProvider validates arguments", () => {
    assert.throws(() => createHostProvider("", 1), /non-empty string/);
    assert.throws(() => createHostProvider("iface", -1), /non-negative integer/);
    assert.throws(() => createHostProvider("iface", 1.5), /non-negative integer/);
    assert.throws(() => createHostProvider("iface", 1, "not a fn"), /must be a function or null/);
});

// ---------------------------------------------------------------------------
// normalizeMemoryContext — bigint / number coercion + string-encoding
// ---------------------------------------------------------------------------

test("normalizeMemoryContext accepts bigint u64 handles", () => {
    const ctx = normalizeMemoryContext({
        memory: 0x1n,
        realloc: 0xdeadbeefn,
        stringEncoding: "utf8",
    });
    assert.equal(ctx.memory, 0x1n);
    assert.equal(ctx.realloc, 0xdeadbeefn);
    assert.equal(ctx.stringEncoding, "utf8");
});

test("normalizeMemoryContext coerces safe-integer numbers to bigint", () => {
    const ctx = normalizeMemoryContext({
        memory: 1,
        realloc: 2,
        stringEncoding: "utf16",
    });
    assert.equal(typeof ctx.memory, "bigint");
    assert.equal(ctx.memory, 1n);
    assert.equal(typeof ctx.realloc, "bigint");
    assert.equal(ctx.realloc, 2n);
});

test("normalizeMemoryContext rejects Number > MAX_SAFE_INTEGER", () => {
    assert.throws(
        () => normalizeMemoryContext({
            memory: Number.MAX_SAFE_INTEGER + 1,
            realloc: 0n,
            stringEncoding: "utf8",
        }),
        /exceeds Number\.MAX_SAFE_INTEGER/,
    );
});

test("normalizeMemoryContext rejects negative handles", () => {
    assert.throws(
        () => normalizeMemoryContext({ memory: -1n, realloc: 0n, stringEncoding: "utf8" }),
        /non-negative/,
    );
    assert.throws(
        () => normalizeMemoryContext({ memory: -1, realloc: 0n, stringEncoding: "utf8" }),
        /non-negative/,
    );
});

test("normalizeMemoryContext accepts kebab-case string-encoding key", () => {
    const ctx = normalizeMemoryContext({
        memory: 0n,
        realloc: 0n,
        "string-encoding": "latin1-or-utf16",
    });
    assert.equal(ctx.stringEncoding, "latin1-or-utf16");
});

test("normalizeMemoryContext rejects unknown string-encoding", () => {
    assert.throws(
        () => normalizeMemoryContext({ memory: 0n, realloc: 0n, stringEncoding: "ascii" }),
        /unknown string-encoding 'ascii'/,
    );
});

test("STRING_ENCODINGS matches the WIT variant arms", () => {
    assert.deepEqual([...STRING_ENCODINGS], ["utf8", "utf16", "latin1-or-utf16"]);
});

// ---------------------------------------------------------------------------
// attachMemory on the provider slot itself
// ---------------------------------------------------------------------------

test("attachMemoryStoresContextOnProviderSlot: populates memory field", () => {
    const p = createHostProvider("iface", 2);
    const ok = p.attachMemory({
        memory: 42n,
        realloc: 99n,
        stringEncoding: "utf8",
    });
    assert.equal(ok, true);
    assert.deepEqual(p.memory, { memory: 42n, realloc: 99n, stringEncoding: "utf8" });
});

test("attachMemory has replace-semantics on repeated calls", () => {
    const p = createHostProvider("iface", 0);
    p.attachMemory({ memory: 1n, realloc: 2n, stringEncoding: "utf8" });
    p.attachMemory({ memory: 3n, realloc: 4n, stringEncoding: "utf16" });
    assert.deepEqual(p.memory, { memory: 3n, realloc: 4n, stringEncoding: "utf16" });
});

test("providerWithoutAttachMemoryFallsBackToNullMemory: default is null", () => {
    const p = createHostProvider("iface", 1);
    assert.equal(p.memory, null);
});

// ---------------------------------------------------------------------------
// createProviderRegistry — mints handles, routes attachMemory
// ---------------------------------------------------------------------------

test("createProviderRegistry.register returns non-zero handle", () => {
    const reg = createProviderRegistry();
    const p = createHostProvider("iface", 1);
    const h = reg.register(p);
    assert.ok(h > 0);
    assert.equal(reg.lookup(h), p);
});

test("attachMemoryOnUnknownProviderHandleReturnsFalse: bogus handle → false", () => {
    const reg = createProviderRegistry();
    const ok = reg.attachMemory(9999, {
        memory: 0n, realloc: 0n, stringEncoding: "utf8",
    });
    assert.equal(ok, false);
});

test("createProviderRegistry.attachMemory routes through the slot", () => {
    const reg = createProviderRegistry();
    const p = createHostProvider("iface", 1);
    const h = reg.register(p);
    const ok = reg.attachMemory(h, {
        memory: 7n, realloc: 11n, stringEncoding: "utf8",
    });
    assert.equal(ok, true);
    assert.deepEqual(p.memory, { memory: 7n, realloc: 11n, stringEncoding: "utf8" });
});

// ---------------------------------------------------------------------------
// createTransport().attachMemory / getProviderMemory
// ---------------------------------------------------------------------------

test("transport.attachMemory stores context on the callback slot", () => {
    const t = createTransport();
    t.registerHostCallback(1, () => ({ ok: new Uint8Array(0) }));
    const ok = t.attachMemory(1, {
        memory: 0x100n, realloc: 0x200n, stringEncoding: "utf8",
    });
    assert.equal(ok, true);
    assert.deepEqual(t.getProviderMemory(1), {
        memory: 0x100n, realloc: 0x200n, stringEncoding: "utf8",
    });
});

test("transport.attachMemory on unknown handle returns false", () => {
    const t = createTransport();
    const ok = t.attachMemory(1234, {
        memory: 0n, realloc: 0n, stringEncoding: "utf8",
    });
    assert.equal(ok, false);
});

test("transport slot without attachMemory keeps memory: null", () => {
    const t = createTransport();
    t.registerHostCallback(2, () => ({ ok: new Uint8Array(0) }));
    assert.equal(t.getProviderMemory(2), null);
});

test("transport.registerHostCallback preserves an earlier-attached memory context", () => {
    // registerHostCallback may run AFTER attachMemory (e.g. an embedder
    // wires memory-mode up front, then swaps in a real dispatcher).
    // The memory context must survive the dispatcher-swap — mirrors
    // the replace-vs-additive discipline in
    // `RuntimeState::attach_host_provider_memory`.
    const t = createTransport();
    t.registerHostCallback(3, () => ({ ok: new Uint8Array(0) }));
    t.attachMemory(3, { memory: 5n, realloc: 6n, stringEncoding: "utf16" });
    t.registerHostCallback(3, () => ({ ok: new Uint8Array([1]) }));
    assert.deepEqual(t.getProviderMemory(3), {
        memory: 5n, realloc: 6n, stringEncoding: "utf16",
    });
});
