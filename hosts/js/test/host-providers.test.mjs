import { test } from "node:test";
import assert from "node:assert/strict";

import {
    HostProvider,
    createProviderRegistry,
    defaultEmbedderCallbacks,
} from "../src/host-providers.mjs";

test("register a provider returns a positive handle", () => {
    const reg = createProviderRegistry();
    const p = new HostProvider("wasi:example/thing@0.1.0", 3, () => ({ ok: new Uint8Array(0) }));
    const h = reg.register(p);
    assert.ok(h > 0, "handle must be non-zero");
    assert.equal(reg.size(), 1);
});

test("lookup by handle returns the same provider", () => {
    const reg = createProviderRegistry();
    const p = new HostProvider("iface", 1, () => ({ ok: new Uint8Array(0) }));
    const h = reg.register(p);
    assert.equal(reg.lookup(h), p);
});

test("lookup on handle 0 returns null", () => {
    const reg = createProviderRegistry();
    assert.equal(reg.lookup(0), null);
});

test("lookup on unregistered handle returns null", () => {
    const reg = createProviderRegistry();
    assert.equal(reg.lookup(999), null);
});

test("dispatch to registered provider routes by funcIdx", () => {
    const reg = createProviderRegistry();
    const calls = [];
    const p = new HostProvider("iface", 3, (funcIdx, args) => {
        calls.push({ funcIdx, args });
        return { ok: new Uint8Array([funcIdx, args.length]) };
    });
    const h = reg.register(p);
    const r = reg.dispatch(h, 2, new Uint8Array([9, 9, 9]));
    assert.deepEqual(calls, [{ funcIdx: 2, args: new Uint8Array([9, 9, 9]) }]);
    assert.deepEqual(r, { ok: new Uint8Array([2, 3]) });
});

test("dispatch to bogus handle returns err", () => {
    const reg = createProviderRegistry();
    const r = reg.dispatch(42, 0, new Uint8Array(0));
    assert.match(r.err, /invalid provider handle 42/);
});

test("dispatch with funcIdx >= numFuncs returns err", () => {
    const reg = createProviderRegistry();
    const p = new HostProvider("iface", 2, () => ({ ok: new Uint8Array(0) }));
    const h = reg.register(p);
    const r = reg.dispatch(h, 5, new Uint8Array(0));
    assert.match(r.err, /out of bounds/);
});

test("dispatch surfaces provider-thrown errors as .err", () => {
    const reg = createProviderRegistry();
    const p = new HostProvider("iface", 1, () => { throw new Error("boom"); });
    const h = reg.register(p);
    const r = reg.dispatch(h, 0, new Uint8Array(0));
    assert.equal(r.err, "boom");
});

test("HostProvider constructor validates arguments", () => {
    assert.throws(() => new HostProvider("", 1, () => ({ ok: new Uint8Array(0) })));
    assert.throws(() => new HostProvider("x", -1, () => ({ ok: new Uint8Array(0) })));
    assert.throws(() => new HostProvider("x", 1, "not a fn"));
});

test("unregister removes the provider", () => {
    const reg = createProviderRegistry();
    const p = new HostProvider("iface", 1, () => ({ ok: new Uint8Array(0) }));
    const h = reg.register(p);
    assert.ok(reg.unregister(h));
    assert.equal(reg.lookup(h), null);
});

test("defaultEmbedderCallbacks.nowMonotonicNs returns non-decreasing bigint", async () => {
    const cb = defaultEmbedderCallbacks();
    const a = cb.nowMonotonicNs();
    await new Promise(r => setTimeout(r, 1));
    const b = cb.nowMonotonicNs();
    assert.equal(typeof a, "bigint");
    assert.ok(b >= a, `expected b (${b}) >= a (${a})`);
});

test("defaultEmbedderCallbacks.readRandom with len=0 returns empty", () => {
    const cb = defaultEmbedderCallbacks();
    const r = cb.readRandom(0);
    assert.equal(r.length, 0);
});

test("defaultEmbedderCallbacks.readRandom with len=16 returns 16 bytes not all zero", () => {
    const cb = defaultEmbedderCallbacks();
    const r = cb.readRandom(16);
    assert.equal(r.length, 16);
    assert.ok(r.some(b => b !== 0), "all-zero probability is 2^-128, treat as failure");
});
