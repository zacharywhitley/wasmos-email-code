/**
 * `wasmos:browser-opfs` — file system over OPFS.
 *
 * Spec: wit/browser-primitives/opfs.wit.
 * Scope decision: preopens-by-index, flat paths within (design-decisions § 1).
 *
 * Implements the 5-func surface (list-preopens, open, read, write,
 * stat) + an implicit file-handle resource table.  Resource drop
 * is handled via a 6th slot the WIT does not emit explicitly —
 * wasmcm's resource-drop trampoline fires it when the guest drops
 * the handle.
 *
 * Primary backing: real OPFS (`navigator.storage.getDirectory`).
 * Tests + Node consumers inject an in-memory provider via `opts.
 * provider`.
 */
import { decodeFrame, encodeFrame } from '@wasmos/codec';
const INTERFACE_NAME = 'wasmos:browser/opfs@0.1.0';
/** Error thrown by backend ops; mapped to a WIT error-code variant. */
export class OpfsError extends Error {
    kind;
    constructor(kind, message) {
        super(message);
        this.name = 'OpfsError';
        this.kind = kind;
    }
}
// ── Browser OPFS backend ────────────────────────────────────────────
/**
 * Real OPFS backend using the browser's `navigator.storage.getDirectory()`.
 * Each preopen entry maps a label (e.g. "/models") to a directory
 * handle under the OPFS root.  Preopens are shallow — nested
 * preopens are not currently supported.
 */
export function createOpfsBrowserBackend(opts) {
    const labels = Object.keys(opts.preopens);
    const paths = Object.values(opts.preopens);
    let rootPromise = null;
    const getRoot = () => {
        if (!rootPromise) {
            rootPromise = navigator.storage.getDirectory();
        }
        return rootPromise;
    };
    const getPreopenHandle = async (idx) => {
        if (idx < 0 || idx >= labels.length) {
            throw new OpfsError('invalid-arg', `preopen index ${idx} out of range (0..${labels.length - 1})`);
        }
        const relPath = paths[idx];
        let dir = await getRoot();
        if (relPath && relPath !== '/') {
            for (const seg of relPath.split('/').filter(Boolean)) {
                dir = await dir.getDirectoryHandle(seg, { create: true });
            }
        }
        return dir;
    };
    return {
        listPreopens: () => labels.slice(),
        async open(preopenIndex, path, write) {
            const dir = await getPreopenHandle(preopenIndex);
            // Flat path within preopen — walk subdirectories as needed.
            const segments = path.split('/').filter(Boolean);
            if (segments.length === 0) {
                throw new OpfsError('invalid-arg', 'open: empty path');
            }
            const fileName = segments[segments.length - 1];
            let parent = dir;
            for (let i = 0; i < segments.length - 1; i++) {
                parent = await parent.getDirectoryHandle(segments[i], { create: write });
            }
            let fileHandle;
            try {
                fileHandle = await parent.getFileHandle(fileName, { create: write });
            }
            catch (e) {
                const msg = e.message ?? String(e);
                if (msg.includes('not found') || e.name === 'NotFoundError') {
                    throw new OpfsError('not-found', `open: ${path}: not found`);
                }
                throw new OpfsError('io-error', `open: ${path}: ${msg}`);
            }
            return new BrowserOpenedFile(fileHandle, write);
        },
    };
}
class BrowserOpenedFile {
    #fileHandle;
    #writable;
    #writer = null;
    constructor(fileHandle, writable) {
        this.#fileHandle = fileHandle;
        this.#writable = writable;
    }
    async read(offset, max) {
        const file = await this.#fileHandle.getFile();
        const start = Number(offset);
        const end = Math.min(file.size, start + Number(max));
        if (start >= file.size)
            return new Uint8Array();
        const slice = file.slice(start, end);
        const buf = await slice.arrayBuffer();
        return new Uint8Array(buf);
    }
    async write(offset, bytes) {
        if (!this.#writable) {
            throw new OpfsError('permission-denied', 'write: file opened read-only');
        }
        if (!this.#writer) {
            this.#writer = await this.#fileHandle.createWritable({ keepExistingData: true });
        }
        await this.#writer.seek(Number(offset));
        // Narrow buffer type for FileSystemWritableFileStream — TS 5.9+
        // insists the write chunk's underlying buffer be ArrayBuffer,
        // not ArrayBufferLike.  Copy via Blob construction is cheap
        // and keeps the writable happy.
        await this.#writer.write(new Blob([new Uint8Array(bytes).buffer]));
        return BigInt(bytes.length);
    }
    async stat() {
        const file = await this.#fileHandle.getFile();
        return {
            kind: 'regular-file',
            size: BigInt(file.size),
            mtimeNs: BigInt(file.lastModified) * 1000000n,
        };
    }
    async close() {
        if (this.#writer) {
            await this.#writer.close();
            this.#writer = null;
        }
    }
}
// ── In-memory backend (for tests + Node) ────────────────────────────
/**
 * In-memory OPFS stand-in.  Each preopen is a map of relative path
 * → bytes.  Writes are visible to subsequent reads on the same
 * instance.  Does NOT persist.
 */
export function createOpfsMemoryBackend(opts) {
    const preopens = opts.preopens.map((p) => ({
        label: p.label,
        files: new Map(Object.entries(p.files)),
    }));
    return {
        listPreopens: () => preopens.map((p) => p.label),
        async open(preopenIndex, path, write) {
            const po = preopens[preopenIndex];
            if (!po) {
                throw new OpfsError('invalid-arg', `preopen index ${preopenIndex} out of range`);
            }
            const normalized = path.replace(/^\/+/, '');
            let bytes = po.files.get(normalized);
            if (!bytes) {
                if (!write) {
                    throw new OpfsError('not-found', `open: ${path}: not found in '${po.label}'`);
                }
                bytes = new Uint8Array();
                po.files.set(normalized, bytes);
            }
            return new MemoryOpenedFile(po.files, normalized, bytes, write);
        },
    };
}
class MemoryOpenedFile {
    #files;
    #name;
    #bytes;
    #writable;
    constructor(files, name, bytes, writable) {
        this.#files = files;
        this.#name = name;
        this.#bytes = bytes;
        this.#writable = writable;
    }
    async read(offset, max) {
        const start = Number(offset);
        const end = Math.min(this.#bytes.length, start + Number(max));
        if (start >= this.#bytes.length)
            return new Uint8Array();
        return this.#bytes.slice(start, end);
    }
    async write(offset, bytes) {
        if (!this.#writable)
            throw new OpfsError('permission-denied', 'write: read-only');
        const start = Number(offset);
        const newLen = Math.max(this.#bytes.length, start + bytes.length);
        if (newLen > this.#bytes.length) {
            const grown = new Uint8Array(newLen);
            grown.set(this.#bytes);
            this.#bytes = grown;
        }
        this.#bytes.set(bytes, start);
        this.#files.set(this.#name, this.#bytes);
        return BigInt(bytes.length);
    }
    async stat() {
        return { kind: 'regular-file', size: BigInt(this.#bytes.length), mtimeNs: 0n };
    }
    async close() {
        // No-op for in-memory.
    }
}
const ERROR_CODE_TAGS = [
    'not-found',
    'permission-denied',
    'invalid-arg',
    'io-error',
    'bad-handle',
];
function errorToVariant(e) {
    const idx = ERROR_CODE_TAGS.indexOf(e.kind);
    const payload = e.kind === 'io-error'
        ? { tag: 'string', val: e.message }
        : null;
    return {
        tag: 'variant',
        caseIndex: idx >= 0 ? idx : 3,
        caseName: e.kind,
        payload,
    };
}
function bytesToListU8(bytes) {
    return {
        tag: 'list',
        items: Array.from(bytes, (b) => ({ tag: 'u8', val: b })),
    };
}
function extractBytes(arg) {
    if (!arg || arg.tag !== 'list')
        return new Uint8Array();
    return new Uint8Array(arg.items.map((it) => it.val & 0xff));
}
function extractU64(arg) {
    if (!arg)
        return 0n;
    if (arg.tag === 'u64' || arg.tag === 's64')
        return arg.val;
    if ('val' in arg) {
        const v = arg.val;
        if (typeof v === 'bigint')
            return v;
        if (typeof v === 'number')
            return BigInt(v);
    }
    return 0n;
}
function extractU32(arg) {
    if (!arg)
        return 0;
    if (arg.tag === 'u32' || arg.tag === 's32')
        return arg.val;
    return 0;
}
function extractString(arg) {
    if (arg?.tag === 'string')
        return arg.val;
    return '';
}
function extractBool(arg) {
    return arg?.tag === 'bool' ? arg.val : false;
}
function extractHandle(arg) {
    if (!arg)
        return 0;
    if (arg.tag === 'own' || arg.tag === 'borrow')
        return arg.handle;
    return 0;
}
export function createOpfsRegistration(opts) {
    const { backend } = opts;
    const handles = new Map();
    let nextHandle = 1;
    // Slot order follows wasi-browser-fs's component binary — not the
    // source WIT order.  Verified via `wasm-tools print` on
    // wasi_browser_fs.wasm: `open` (slot 0), `stat` (1), `list-preopens`
    // (2), `read` (3), `write` (4).  Resource-drops are routed through a
    // separate synthesized trampoline, not through this host-call path.
    //
    // Source WIT order would be list-preopens/open/read/write/stat; the
    // compose pass renumbers.  Dispatching by source order instead of
    // this binary order yields a "canonical: type mismatch: expected
    // list, got result" trap when the preview1 adapter's fd_prestat_get
    // walks get-directories (which eventually calls list-preopens).
    const router = async (funcIdx, argsFrame) => {
        const args = decodeFrame(argsFrame);
        try {
            switch (funcIdx) {
                case 0: { // open(preopen-index: u32, path: string, write: bool) -> result<file-handle, error-code>
                    const preopenIndex = extractU32(args[0]);
                    const path = extractString(args[1]);
                    const write = extractBool(args[2]);
                    const file = await backend.open(preopenIndex, path, write);
                    const h = nextHandle++;
                    handles.set(h, file);
                    return encodeFrame([
                        {
                            tag: 'result',
                            ok: true,
                            payload: { tag: 'own', handle: h },
                        },
                    ]);
                }
                case 1: { // stat(handle) -> result<stat-record, error-code>
                    const h = extractHandle(args[0]);
                    const file = handles.get(h);
                    if (!file)
                        throw new OpfsError('bad-handle', `stat: unknown handle ${h}`);
                    const info = await file.stat();
                    return encodeFrame([
                        {
                            tag: 'result',
                            ok: true,
                            payload: {
                                tag: 'record',
                                fields: [
                                    {
                                        name: 'kind',
                                        value: {
                                            tag: 'enum',
                                            caseIndex: info.kind === 'regular-file' ? 0 : 1,
                                            caseName: info.kind,
                                        },
                                    },
                                    { name: 'size', value: { tag: 'u64', val: info.size } },
                                    { name: 'mtime-ns', value: { tag: 'u64', val: info.mtimeNs } },
                                ],
                            },
                        },
                    ]);
                }
                case 2: { // list-preopens -> list<string>
                    const labels = backend.listPreopens();
                    return encodeFrame([
                        {
                            tag: 'list',
                            items: labels.map((s) => ({ tag: 'string', val: s })),
                        },
                    ]);
                }
                case 3: { // read(handle: borrow<file-handle>, offset: u64, max: u64) -> result<list<u8>, error-code>
                    const h = extractHandle(args[0]);
                    const offset = extractU64(args[1]);
                    const max = extractU64(args[2]);
                    const file = handles.get(h);
                    if (!file)
                        throw new OpfsError('bad-handle', `read: unknown handle ${h}`);
                    const bytes = await file.read(offset, max);
                    return encodeFrame([
                        {
                            tag: 'result',
                            ok: true,
                            payload: bytesToListU8(bytes),
                        },
                    ]);
                }
                case 4: { // write(handle, offset: u64, bytes: list<u8>) -> result<u64, error-code>
                    const h = extractHandle(args[0]);
                    const offset = extractU64(args[1]);
                    const bytes = extractBytes(args[2]);
                    const file = handles.get(h);
                    if (!file)
                        throw new OpfsError('bad-handle', `write: unknown handle ${h}`);
                    const n = await file.write(offset, bytes);
                    return encodeFrame([
                        {
                            tag: 'result',
                            ok: true,
                            payload: { tag: 'u64', val: n },
                        },
                    ]);
                }
                default:
                    throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range`);
            }
        }
        catch (e) {
            if (e instanceof OpfsError) {
                return encodeFrame([
                    {
                        tag: 'result',
                        ok: false,
                        payload: errorToVariant(e),
                    },
                ]);
            }
            throw e;
        }
    };
    return {
        interfaceName: INTERFACE_NAME,
        // 5 funcs: open, stat, list-preopens, read, write.  Resource-drops
        // for file-handle are routed through wasmcm's synthesized
        // resource-drop trampoline and do NOT consume a slot in this
        // host-call table (confirmed via wasm-tools print of composed
        // artifact's `wit-component-shim-instance` aliases).
        numFuncs: 5,
        makeRouter: () => router,
    };
}
//# sourceMappingURL=opfs.js.map