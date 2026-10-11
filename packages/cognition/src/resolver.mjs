// ArtifactResolver — JS-side mirror of cognitionc's
// ArtifactResolver trait. Given a xet:// pointer (or the
// digest hex), return the raw bytes. Implementations bridge
// to whatever CAS the runtime has (fetch to HF Xet hub,
// browser IndexedDB, in-memory Map for tests).
//
// See docs/spec/cognition-model-package-format.md §Consumer
// resolution.

/**
 * Parse a `xet://sha256:<64-hex>` pointer into its hex form.
 * Returns null on malformed input.
 * @param {string} uri
 * @returns {string | null}
 */
export function parseXetPointer(uri) {
    if (typeof uri !== 'string') return null;
    const prefix = 'xet://sha256:';
    if (!uri.startsWith(prefix)) return null;
    const hex = uri.slice(prefix.length);
    if (hex.length !== 64) return null;
    if (!/^[0-9a-fA-F]{64}$/.test(hex)) return null;
    return hex.toLowerCase();
}

/**
 * In-memory ArtifactResolver keyed by lowercase sha256 hex.
 * Uses a Map<string, Uint8Array>. Suitable for tests + small
 * demos; production uses IndexedDB or a hub-backed resolver.
 */
export class MemoryArtifactResolver {
    constructor() {
        this._store = new Map();
    }

    /**
     * Insert bytes under their sha256 digest. Returns the
     * hex-encoded digest so callers can round-trip pointers.
     * @param {Uint8Array} bytes
     * @returns {Promise<string>}
     */
    async put(bytes) {
        const digest = await sha256Hex(bytes);
        this._store.set(digest, bytes);
        return digest;
    }

    /**
     * Look up bytes by xet://sha256:<hex> pointer OR by bare
     * hex digest.
     * @param {string} pointerOrHex
     * @returns {Promise<Uint8Array>}
     */
    async resolve(pointerOrHex) {
        const hex = parseXetPointer(pointerOrHex) ?? pointerOrHex.toLowerCase();
        const bytes = this._store.get(hex);
        if (!bytes) {
            throw new Error(`ArtifactResolver: no bytes for digest ${hex}`);
        }
        return bytes;
    }

    /** @param {string} pointerOrHex */
    async has(pointerOrHex) {
        const hex = parseXetPointer(pointerOrHex) ?? pointerOrHex.toLowerCase();
        return this._store.has(hex);
    }
}

/**
 * HuggingFace Xet Hub-backed resolver. Fetches
 * https://huggingface.co/datasets/xet-content/blob/main/<hex>
 * on miss, caches in-memory for the process lifetime. Real
 * production would also stripe through IndexedDB for
 * cross-session persistence.
 *
 * `fetch` param defaults to global fetch; tests can pass a
 * fake.
 */
export class HuggingFaceXetResolver {
    /**
     * @param {object} options
     * @param {string} [options.baseUrl] - Base URL for xet blob fetch.
     * @param {typeof fetch} [options.fetch]
     * @param {string} [options.token] - HF access token (Bearer).
     */
    constructor(options = {}) {
        this._baseUrl = options.baseUrl ?? 'https://huggingface.co/xet-content';
        this._fetch = options.fetch ?? globalThis.fetch;
        this._token = options.token;
        this._cache = new Map();
    }

    /**
     * @param {string} pointerOrHex
     * @returns {Promise<Uint8Array>}
     */
    async resolve(pointerOrHex) {
        const hex = parseXetPointer(pointerOrHex) ?? pointerOrHex.toLowerCase();
        if (this._cache.has(hex)) return this._cache.get(hex);
        const url = `${this._baseUrl}/${hex}`;
        const headers = {};
        if (this._token) headers['Authorization'] = `Bearer ${this._token}`;
        const resp = await this._fetch(url, { headers });
        if (!resp.ok) {
            throw new Error(`HuggingFaceXetResolver: HTTP ${resp.status} from ${url}`);
        }
        const buf = new Uint8Array(await resp.arrayBuffer());
        // Re-hash to catch upstream corruption. Cheap on the
        // JS side; matches Rust ArtifactResolver's contract.
        const actual = await sha256Hex(buf);
        if (actual !== hex) {
            throw new Error(`HuggingFaceXetResolver: digest mismatch — expected ${hex}, got ${actual}`);
        }
        this._cache.set(hex, buf);
        return buf;
    }

    /** @param {string} pointerOrHex */
    async has(pointerOrHex) {
        const hex = parseXetPointer(pointerOrHex) ?? pointerOrHex.toLowerCase();
        // Best-effort: check cache, then HEAD the URL.
        if (this._cache.has(hex)) return true;
        const url = `${this._baseUrl}/${hex}`;
        const headers = {};
        if (this._token) headers['Authorization'] = `Bearer ${this._token}`;
        try {
            const resp = await this._fetch(url, { method: 'HEAD', headers });
            return resp.ok;
        } catch {
            return false;
        }
    }
}

/**
 * Hash bytes with SHA-256, return lowercase hex.
 * Uses SubtleCrypto (available in Node 20+ and all browsers).
 * @param {Uint8Array} bytes
 * @returns {Promise<string>}
 */
export async function sha256Hex(bytes) {
    const buf = await crypto.subtle.digest('SHA-256', bytes);
    return Array.from(new Uint8Array(buf))
        .map((b) => b.toString(16).padStart(2, '0'))
        .join('');
}
