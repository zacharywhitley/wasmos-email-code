// Browser adopt-mode driver for the wasi-nn image-classify-litert
// composed artifact.
//
// Sibling of `./embed.js` / `./embed-e5.js` / `./gliner.js` — same
// WasmosBrowserInvoker pattern, different capability (image →
// ImageNet class index via a LiteRT MobileNet).
//
// # Composed wasm imports (adopt variant)
//
//   - wasip2:host/primitives@0.1.0   (V1 — 19 funcs)
//   - wasi:cli/terminal-{input,output,stdin,stdout,stderr}@0.2.3
//   - wasmos:image/{types,image}@0.1.0
//
// The wasi-rs shim is already plugged in, so wasi:filesystem /
// wasi:io / wasi:http never surface at the outer world — the fs
// reads come through `wasip2:host/primitives::fs-*` and route into
// our in-memory FS provider.
//
// # Verb
//
//   tegmentum:wasi-nn-image-classify-smoke/tester#classify(
//     image-path: string,  // e.g. "/inputs/foo.png"
//     model-path: string,  // e.g. "/models/mobilenet.tflite?encoding=tensorflowlite"
//   ) -> result<smoke-result, string>
//
//   smoke-result = record {
//     argmax: u32,
//     argmax-value: f32,
//     sample-count: u32,
//   }

import * as wasmosBrowser from '@tegmentum/wasmos-browser';
import { WasmosBrowserInvoker } from '@tegmentum/cognition';
import { decodeFrame, encodeFrame, val } from './codec.js';
import {
    makePrimitivesRouter,
    PRIMITIVES_NAMES_V2,
} from './speech.js';
import { createNullFsProvider, FsHostError } from './wasi-fs-impl.js';
import {
    WASMOS_IMAGE_NUM_FUNCS,
    makeWasmosImageRouter,
} from './wasmos-image-impl.js';

// classify-litert.adopt.wasm imports 21 primitives funcs (V2 minus
// slot 21 `fs-stat-at`).  Mirrors embed-common.js's
// `PRIMITIVES_NAMES_EMBED_V2_21` slice.  V1 (19 funcs) misses
// `fs-pread` + `fs-pwrite` and trips a canon-lower trap at idx 19.
const PRIMITIVES_NAMES_CLASSIFY_V2_21 = PRIMITIVES_NAMES_V2.slice(0, 21);
const PRIMITIVES_NUM_FUNCS = PRIMITIVES_NAMES_CLASSIFY_V2_21.length;  // 21
const TERMINAL_NULL_NUM_FUNCS = 0;
const TERMINAL_STDIO_NUM_FUNCS = 1;
const RUNTIME_GUEST_URL = '/runtime/wasmcm_runtime_guest.wasm';

// wasi-nn-image-classify-litert.adopt.wasm — the wasi-rs-wrapped
// variant.  Its outer world narrows down to the 8 imports our
// dedicated spec covers (wasip2:host/primitives + 5 wasi:cli/terminal-*
// + wasmos:image/{types,image}).  The sibling .runtime.wasm
// exposes the full wasi:* stack (environment, exit, io/poll,
// filesystem, http, random, clocks …) and expects the Node-bench
// pipeline in speech.js to satisfy them; using it here would
// require threading 15+ additional routers into this invoker.
const COMPOSED_URL = '/runtime/wasi-nn-image-classify-litert.adopt.wasm';

const FS_KIND_REGULAR_FILE = 4;
const FS_KIND_DIRECTORY = 3;

/**
 * Build an in-memory fs provider with TWO preopens — `/models` and
 * `/inputs` — matching the bench driver's shape.  The composed wasm
 * resolves absolute paths like `/models/foo.tflite` by walking the
 * preopens list and taking the one that is a prefix.
 *
 * @param {Record<string, Uint8Array>} modelFiles  key is bare filename
 * @param {Record<string, Uint8Array>} inputFiles  key is bare filename
 */
function createTwoMountInMemoryFs(modelFiles, inputFiles) {
    const PREOPENS = [
        { virtualPath: '/models', files: modelFiles },
        { virtualPath: '/inputs', files: inputFiles },
    ];
    const openTable = new Map();
    let nextFd = 1000;

    function resolveMount(path) {
        for (let i = 0; i < PREOPENS.length; i++) {
            const po = PREOPENS[i];
            if (path === po.virtualPath) return { po, rel: '', poIndex: i };
            if (path.startsWith(po.virtualPath + '/')) {
                return { po, rel: path.slice(po.virtualPath.length + 1), poIndex: i };
            }
        }
        return null;
    }

    return {
        preopenCount() { return PREOPENS.length; },
        preopenName(index) { return PREOPENS[index]?.virtualPath ?? ''; },
        fsOpen(dir, path, _flags) {
            const dirNum = typeof dir === 'bigint' ? Number(dir) : dir;
            // Compose paths like "<preopen>" + "/<rel>" OR absolute path.
            let fullPath = String(path);
            // The runtime may call open with a dir handle 0 (preopen 0)
            // + a relative path like "mobilenet.tflite".  Resolve
            // against that preopen when applicable.
            if (!fullPath.startsWith('/')) {
                const po = PREOPENS[dirNum];
                if (!po) throw FsHostError.invalidArgument(`fs-open: unknown dir handle ${dir}`);
                fullPath = `${po.virtualPath}/${fullPath}`;
            }
            const r = resolveMount(fullPath);
            if (!r) throw FsHostError.notFound(`fs-open: no preopen for '${fullPath}' (have: ${PREOPENS.map((p) => p.virtualPath).join(', ')})`);
            // Strip trailing query string (e.g. ".tflite?encoding=tensorflowlite").
            const rel = r.rel.split('?')[0];
            if (rel === '' || rel === '.') {
                const fd = nextFd++;
                openTable.set(fd, { isDir: true });
                return fd;
            }
            const bytes = r.po.files[rel];
            if (!bytes) {
                const known = Object.keys(r.po.files).slice(0, 5).join(', ') || 'none';
                throw FsHostError.notFound(`fs-open: no file '${rel}' in mount '${r.po.virtualPath}' (known: ${known})`);
            }
            const fd = nextFd++;
            openTable.set(fd, { bytes, offset: 0, isDir: false });
            return fd;
        },
        fsRead(fd, maxLen) {
            const entry = openTable.get(fd);
            if (!entry) throw FsHostError.invalidArgument(`fs-read: unknown fd ${fd}`);
            if (entry.isDir) throw FsHostError.invalidArgument(`fs-read: fd ${fd} is a directory`);
            const remaining = entry.bytes.length - entry.offset;
            const take = Math.min(remaining, maxLen);
            const out = new Uint8Array(entry.bytes.subarray(entry.offset, entry.offset + take));
            entry.offset += take;
            return out;
        },
        fsStat(fd) {
            const entry = openTable.get(fd);
            if (!entry) throw FsHostError.invalidArgument(`fs-stat: unknown fd ${fd}`);
            if (entry.isDir) return { kind: FS_KIND_DIRECTORY, sizeBytes: 0n, mtimeNs: 0n };
            return { kind: FS_KIND_REGULAR_FILE, sizeBytes: BigInt(entry.bytes.length), mtimeNs: 0n };
        },
        fsClose(fd) {
            if (!openTable.delete(fd)) throw FsHostError.invalidArgument(`fs-close: unknown fd ${fd}`);
        },
    };
}

function makeTerminalNullRouter(_iface) {
    return () => encodeFrame([]);
}
function makeTerminalStdioRouter() {
    // Composed wasm reads/writes stdin/stdout/stderr via resource
    // get-* leaves; return a trivial resource handle (0).
    return () => encodeFrame([val.u32(0)]);
}

let _factory = null;

function createFactory() {
    const state = {
        fsProvider: null,
        modelBytes: null,
        imageBytes: null,
        imageName: 'input.png',
        modelName: 'mobilenet.tflite',
    };

    const invoker = new WasmosBrowserInvoker({
        wasmosBrowser,
        runtimeGuestUrl: RUNTIME_GUEST_URL,
        buildImportRouters: () => [
            {
                interfaceName: 'wasip2:host/primitives@0.1.0',
                numFuncs: PRIMITIVES_NUM_FUNCS,
                makeRouter: () => makePrimitivesRouter(
                    state.fsProvider ?? createNullFsProvider(),
                    null,
                    PRIMITIVES_NAMES_CLASSIFY_V2_21,
                ),
            },
            { interfaceName: 'wasi:cli/terminal-input@0.2.3',  numFuncs: TERMINAL_NULL_NUM_FUNCS,  makeRouter: () => makeTerminalNullRouter('wasi:cli/terminal-input@0.2.3') },
            { interfaceName: 'wasi:cli/terminal-output@0.2.3', numFuncs: TERMINAL_NULL_NUM_FUNCS,  makeRouter: () => makeTerminalNullRouter('wasi:cli/terminal-output@0.2.3') },
            { interfaceName: 'wasi:cli/terminal-stdin@0.2.3',  numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
            { interfaceName: 'wasi:cli/terminal-stdout@0.2.3', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
            { interfaceName: 'wasi:cli/terminal-stderr@0.2.3', numFuncs: TERMINAL_STDIO_NUM_FUNCS, makeRouter: makeTerminalStdioRouter },
            { interfaceName: 'wasmos:image/types@0.1.0', numFuncs: 0, makeRouter: () => () => encodeFrame([]) },
            { interfaceName: 'wasmos:image/image@0.1.0', numFuncs: WASMOS_IMAGE_NUM_FUNCS, makeRouter: () => makeWasmosImageRouter() },
        ],
        encodeArgs: (frame) => frame,
        decodeResult: (frame) => frame,
    });

    let _pipeline = null;

    async function configure({ modelBytes, imageBytes, modelName = 'mobilenet.tflite', imageName = 'input.png' }) {
        if (!(modelBytes instanceof Uint8Array)) {
            throw new Error('classify-litert.configure: modelBytes must be a Uint8Array');
        }
        if (!(imageBytes instanceof Uint8Array)) {
            throw new Error('classify-litert.configure: imageBytes must be a Uint8Array');
        }
        state.modelBytes = modelBytes;
        state.imageBytes = imageBytes;
        state.modelName = modelName;
        state.imageName = imageName;
        state.fsProvider = createTwoMountInMemoryFs(
            { [modelName]: modelBytes },
            { [imageName]: imageBytes },
        );
        // Any config change invalidates the invoker's cached boot.
        _pipeline = null;
    }

    async function bootPipeline() {
        if (_pipeline) return _pipeline;
        const compResp = await fetch(COMPOSED_URL);
        if (!compResp.ok) throw new Error(`fetch ${COMPOSED_URL}: ${compResp.status}`);
        const compBytes = new Uint8Array(await compResp.arrayBuffer());
        const boot = await invoker.warmup(compBytes);
        _pipeline = { boot, composedBytes: compBytes };
        return _pipeline;
    }

    /**
     * Classify the currently-configured image against the
     * currently-configured model.
     *
     * @returns {Promise<{argmax: number, argmaxValue: number, sampleCount: number, ms: number}>}
     */
    async function classify() {
        if (!state.fsProvider) {
            throw new Error('classify-litert: call configure({modelBytes, imageBytes}) before classify()');
        }
        await bootPipeline();
        const imagePath = `/inputs/${state.imageName}`;
        const modelPath = `/models/${state.modelName}?encoding=tensorflowlite`;
        const argFrame = encodeFrame([val.string(imagePath), val.string(modelPath)]);
        const t0 = performance.now();
        const resultFrame = await invoker.invoke('classify', argFrame, {
            composedWasm: _pipeline.composedBytes,
            interface: 'tegmentum:wasi-nn-image-classify-smoke/tester',
        });
        const ms = performance.now() - t0;
        const decoded = decodeFrame(resultFrame);
        if (decoded.length !== 1 || decoded[0].tag !== 'result') {
            throw new Error(`classify: expected 1 result, got ${JSON.stringify(decoded).slice(0, 200)}`);
        }
        const outer = decoded[0].val;
        if (!outer.isOk) {
            const errMsg = outer.payload?.val ?? '<no message>';
            throw new Error(`classify failed: ${errMsg}`);
        }
        const rec = outer.payload.val;
        const findField = (k) => rec.find(([key]) => key === k)?.[1];
        const argmax = (findField('argmax')?.val ?? 0) >>> 0;
        const argmaxValue = findField('argmax-value')?.val ?? NaN;
        const sampleCount = (findField('sample-count')?.val ?? 0) >>> 0;
        return { argmax, argmaxValue: Number(argmaxValue), sampleCount, ms };
    }

    return { configure, classify };
}

export async function getClassifyService() {
    if (!_factory) _factory = createFactory();
    return _factory;
}
