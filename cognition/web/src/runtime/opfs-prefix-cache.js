// OpfsPrefixCache — JS mirror of cognition-llm's FsPrefixCache
// (§37 KV cache keying + §36 session persistence) for the browser
// lane.
//
// # Layout
//
// * KV state bytes → xet-wasm's OPFS-backed CAS via
//   `putBytesIntoXet` (sha256-addressed, deduped).
// * KvKey metadata + state digest → localStorage index under
//   `cognition-kv:<namespace>`. Index is a JSON array of
//   `{ keyHex, keyJson, stateDigest, insertedAt }` records.
//
// The split mirrors the Rust FsPrefixCache's split of
// `<hex>.json` (metadata) + `<hex>.bin` (raw KV state). Same
// rationale: the KV blob stays out of JSON encoding so
// megabyte-scale state doesn't get base64-inflated.
//
// # LRU eviction
//
// The localStorage index is bounded to `maxEntries` — a re-insert
// past the cap drops the oldest record from the index. The
// underlying CAS bytes are NOT automatically removed — they're
// content-addressed and may still be referenced by another
// namespace. Explicit purge via `clear()` wipes both layers.
//
// # Concurrency
//
// Single-tab semantics. Two tabs writing the same namespace race
// on the localStorage index — the content-addressed CAS prevents
// same-digest clobber but the LRU cap can drift. Matches the
// Rust FsPrefixCache's per-user single-writer contract.
//
// # KvKey shape (JS-side view)
//
// Callers hand in KvKey as a plain object mirroring the Rust
// serde-JSON shape:
//
//   {
//     modelDigest: "sha256:…",
//     tokenizerDigest: "sha256:…",
//     engineSemver: "cognition.ggml/0.1.0",
//     precision: "fp16",
//     tokenSequence: [1, 2, 3, …],
//     modelOptions: [["n_ctx", "2048"], …],
//   }
//
// The helper computes a stable content hash over the six axes
// (matching the Rust `KvKey::content_hash` construction) for
// filesystem-style key comparison.

import {
    clearXetCache,
    putBytesIntoXet,
} from './xet-model-fetch.js';
import {
    openCognitionStore,
    readByDigestOrNull,
} from './cognition-model-store.js';

const INDEX_PREFIX = 'cognition-kv:';

function indexKeyFor(namespace) {
    return `${INDEX_PREFIX}${namespace}`;
}

/**
 * Canonicalize a KvKey to bytes and sha256 it. Matches the Rust
 * `KvKey::content_hash` bit-for-bit: serde-JSON writes fields in
 * struct-declaration order (modelDigest, tokenizerDigest,
 * engineSemver, precision, tokenSequence, modelOptions). The Rust
 * impl feeds each field's canonical bytes into sha256 in that
 * order; we mirror that here so the same key produces the same
 * hex across Rust and JS.
 *
 * @param {object} key
 * @returns {Promise<string>}  lowercase hex
 */
export async function keyContentHashHex(key) {
    const enc = new TextEncoder();
    const parts = [
        enc.encode(key.modelDigest ?? ''),
        enc.encode(key.tokenizerDigest ?? ''),
        enc.encode(key.engineSemver ?? ''),
        enc.encode(key.precision ?? ''),
        // Token sequence: pack u32 LE per token (matches Rust's
        // to_le_bytes feed).
        packU32LE(key.tokenSequence ?? []),
        // Model options: (name, value) pairs, each as
        // len-prefixed UTF-8. Rust feeds `.name.as_bytes()` +
        // `.value.as_bytes()` in order.
        packOptionPairs(key.modelOptions ?? []),
    ];
    const total = parts.reduce((n, p) => n + p.length, 0);
    const buf = new Uint8Array(total);
    let off = 0;
    for (const p of parts) { buf.set(p, off); off += p.length; }
    const digest = await crypto.subtle.digest('SHA-256', buf);
    return Array.from(new Uint8Array(digest))
        .map((b) => b.toString(16).padStart(2, '0'))
        .join('');
}

function packU32LE(nums) {
    const buf = new Uint8Array(nums.length * 4);
    const dv = new DataView(buf.buffer);
    nums.forEach((n, i) => dv.setUint32(i * 4, n >>> 0, true));
    return buf;
}

function packOptionPairs(pairs) {
    const enc = new TextEncoder();
    const chunks = [];
    for (const [name, value] of pairs) {
        chunks.push(enc.encode(String(name)));
        chunks.push(enc.encode(String(value)));
    }
    const total = chunks.reduce((n, c) => n + c.length, 0);
    const buf = new Uint8Array(total);
    let off = 0;
    for (const c of chunks) { buf.set(c, off); off += c.length; }
    return buf;
}

/**
 * How many leading tokens two KvKey token sequences share.
 * Returns `null` if any identity axis (model / tokenizer / engine
 * / precision / model options) differs, matching the Rust
 * `KvKey::shares_prefix_with` semantics.
 */
export function sharesPrefixWith(a, b) {
    if (a.modelDigest !== b.modelDigest) return null;
    if (a.tokenizerDigest !== b.tokenizerDigest) return null;
    if (a.engineSemver !== b.engineSemver) return null;
    if (a.precision !== b.precision) return null;
    if (!optionsEqual(a.modelOptions ?? [], b.modelOptions ?? [])) return null;
    const at = a.tokenSequence ?? [];
    const bt = b.tokenSequence ?? [];
    const lim = Math.min(at.length, bt.length);
    let n = 0;
    while (n < lim && at[n] === bt[n]) n += 1;
    return n;
}

function optionsEqual(a, b) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i += 1) {
        if (a[i][0] !== b[i][0] || a[i][1] !== b[i][1]) return false;
    }
    return true;
}

/**
 * Open (or create) an OPFS-backed prefix cache under `namespace`.
 * Returns an object mirroring the Rust `PrefixCache` trait's
 * shape, plus a `clear` for tests + a "clear cache" UX button.
 *
 * @param {string} namespace
 * @param {{maxEntries?: number, storage?: Storage}} [opts]
 *   `storage` defaults to `window.localStorage`; tests can
 *   inject a Map-like shim.
 */
export async function openOpfsPrefixCache(namespace, opts = {}) {
    const maxEntries = Math.max(1, opts.maxEntries ?? 32);
    const storage = opts.storage ?? (typeof localStorage !== 'undefined' ? localStorage : null);
    if (!storage) {
        throw new Error('OpfsPrefixCache: no storage available (pass opts.storage in Node)');
    }
    // Pre-open the store so first insert doesn't pay init cost.
    await openCognitionStore(namespace);

    const indexKey = indexKeyFor(namespace);

    function readIndex() {
        const raw = storage.getItem(indexKey);
        if (!raw) return [];
        try {
            const parsed = JSON.parse(raw);
            return Array.isArray(parsed) ? parsed : [];
        } catch {
            return [];
        }
    }

    function writeIndex(entries) {
        storage.setItem(indexKey, JSON.stringify(entries));
    }

    /**
     * Insert an entry. Writes KV state to Xet CAS and appends
     * metadata to the localStorage index. Idempotent by keyHex —
     * a re-insert overwrites the existing entry and refreshes
     * recency (moves to end).
     */
    async function insert({ key, state }) {
        const keyHex = await keyContentHashHex(key);
        const stateDigest = await putBytesIntoXet({ namespace, bytes: state });
        let entries = readIndex();
        entries = entries.filter((e) => e.keyHex !== keyHex);
        entries.push({
            keyHex,
            keyJson: key,
            stateDigest,
            insertedAt: Date.now(),
        });
        while (entries.length > maxEntries) entries.shift();
        writeIndex(entries);
        return { keyHex, stateDigest };
    }

    async function exact(key) {
        const keyHex = await keyContentHashHex(key);
        const entries = readIndex();
        const found = entries.find((e) => e.keyHex === keyHex);
        if (!found) return null;
        const store = await openCognitionStore(namespace);
        const state = await readByDigestOrNull(store, found.stateDigest);
        if (!state) return null;
        return { key: found.keyJson, state, digest: found.stateDigest };
    }

    /**
     * Find the entry sharing the longest prefix with `query` AND
     * matching every identity axis. Returns `{key, state, matched}`
     * or `null` on no share.
     */
    async function longestPrefix(query) {
        const entries = readIndex();
        let best = null;
        for (const entry of entries) {
            const matched = sharesPrefixWith(entry.keyJson, query);
            if (matched === null || matched === 0) continue;
            if (!best || matched > best.matched) {
                best = { entry, matched };
            }
        }
        if (!best) return null;
        const store = await openCognitionStore(namespace);
        const state = await readByDigestOrNull(store, best.entry.stateDigest);
        if (!state) return null;
        return { key: best.entry.keyJson, state, matched: best.matched };
    }

    async function clear() {
        await clearXetCache(namespace);
        storage.removeItem(indexKey);
    }

    function len() { return readIndex().length; }
    function isEmpty() { return len() === 0; }

    return { insert, exact, longestPrefix, clear, len, isEmpty };
}
