// Read-only WASI-preopen bundle shim for the adopt-mode primitives
// router. Serves the `fs-open` / `fs-read` / `fs-stat` / `fs-close` /
// `fs-preopen-count` / `fs-preopen-name` leaves declared on
// `wasip2:host/primitives@0.1.0` from a caller-supplied mount table.
//
// # Motivation
//
// The composed `inflect.runtime.wasm` component imports 14 wasi:* view
// interfaces from the wac-composed wasip2 shim stack; those shims
// call the JS-side `wasip2:host/primitives` router in `hosts.js` for
// every leaf. Inflect's `inference-provider-ort` opens
// `/models/inflect-nano/{encoder.onnx,decoder.onnx,config.json}` via
// `std::fs::read` — that resolves through the wasi-libc preopen
// table, which enumerates our preopens via `fs-preopen-count` /
// `fs-preopen-name`, matches the longest prefix, and calls
// `fs-open(preopen_id, relative_path, flags)`.
//
// This module implements the smallest FS surface that satisfies the
// TTS-load path: enumerate preopens, open, stat, read, close. Write /
// seek-past-EOF / symlinks / permissions are intentionally not
// supported — the bundle is a read-only mount. Any fs-* call outside
// that surface returns `unsupported` so callers get a clear signal.
//
// # Handle model
//
// Preopens are numbered 0..N-1 and the guest may pass either a
// preopen id (0..N-1) or an fd returned by a prior `fs-open` back in
// as the `dir` argument. This provider only supports preopen roots as
// `dir` — enough for `std::fs::read("/absolute/path")`, which is what
// Inflect actually does.
//
// # Provider shape
//
// Consumers can supply their own provider (e.g. a browser OPFS or
// fetch-backed one) by implementing the same methods `hosts.js`
// calls. The Node factory below is a reference implementation; the
// hosts.js router treats the provider opaquely.

/**
 * @typedef {object} Mount
 * @property {string} virtualPath   The path the guest expects to see,
 *                                  e.g. `/models/inflect-nano`. Must
 *                                  be a directory (Inflect calls
 *                                  `std::fs::read(virtualPath + "/encoder.onnx")`).
 * @property {string} hostPath      The corresponding directory on the
 *                                  host filesystem, e.g.
 *                                  `/Users/x/inflect-tts/inference-nodejs/models/nano`.
 */

/**
 * @typedef {object} FsProvider
 * @property {() => number}                          preopenCount
 * @property {(index: number) => string}             preopenName
 * @property {(dir: number, path: string, flags: number) => number}     fsOpen
 * @property {(fd: number, maxLen: number) => Uint8Array}               fsRead
 * @property {(fd: number, offset: bigint, maxLen: number) => Uint8Array} fsPread
 * @property {(fd: number, offset: bigint, bytes: Uint8Array) => number}  fsPwrite
 * @property {(fd: number) => { kind: 0|1|2|3, sizeBytes: bigint, mtimeNs: bigint }} fsStat
 * @property {(fd: number) => void}                                     fsClose
 *
 * `fsPread` reads bytes at the ABSOLUTE `offset` without advancing the
 * fd's sequential offset (POSIX pread semantics). Beyond-EOF returns
 * a short read; `offset == sizeBytes` returns an empty `Uint8Array`.
 * `fsPwrite` mirrors the semantics for writes; read-only mounts should
 * throw `permission-denied`. Both landed alongside wasi-rs `0b84d72`
 * (feat/fs-pread-positional-read); adopt-mode consumers see them
 * declared at slots 5-6 of the composed component's outer
 * `wasip2:host/primitives@0.1.0` instance-type when built against a
 * post-`0b84d72` wasi-rs shim stack.
 */

// Host-error tag constants — must match the `host-error` variant
// order in wasip2:host/primitives (see `~/git/wasi-rs/wit/host-primitives.wit`
// and the encoded values in `hosts.js`).
const HOST_ERR_NOT_FOUND = 0;
const HOST_ERR_PERMISSION_DENIED = 1;
const HOST_ERR_INVALID_ARGUMENT = 2;
const HOST_ERR_IO = 3;
const HOST_ERR_INTERNAL = 4;

// wasi fs-kind variant order (per the interface WIT).
export const FS_KIND_REGULAR_FILE = 0;
export const FS_KIND_DIRECTORY = 1;
export const FS_KIND_SYMLINK = 2;
export const FS_KIND_OTHER = 3;

/**
 * A `HostError` carries a variant case-index and an optional string
 * payload. `hosts.js` encodes it into the `host-error` variant on
 * the wire.
 */
export class FsHostError extends Error {
  constructor(caseIndex, message = '') {
    super(message || FsHostError._caseName(caseIndex));
    this.hostErrorCase = caseIndex;
    this.hostErrorMessage = message;
  }
  static notFound(msg) { return new FsHostError(HOST_ERR_NOT_FOUND, msg); }
  static permissionDenied(msg) { return new FsHostError(HOST_ERR_PERMISSION_DENIED, msg); }
  static invalidArgument(msg) { return new FsHostError(HOST_ERR_INVALID_ARGUMENT, msg); }
  static io(msg) { return new FsHostError(HOST_ERR_IO, msg); }
  static internal(msg) { return new FsHostError(HOST_ERR_INTERNAL, msg); }
  static _caseName(i) {
    return ['not-found', 'permission-denied', 'invalid-argument', 'io', 'internal'][i] || 'internal';
  }
}

function mapNodeErrno(err) {
  const code = err && err.code;
  const msg = err && err.message ? String(err.message) : String(err);
  switch (code) {
    case 'ENOENT':
    case 'ENOTDIR':
      return FsHostError.notFound(msg);
    case 'EACCES':
    case 'EPERM':
      return FsHostError.permissionDenied(msg);
    case 'EINVAL':
    case 'EISDIR':
      return FsHostError.invalidArgument(msg);
    default:
      return FsHostError.io(msg);
  }
}

/**
 * Reference provider backed by Node's `node:fs` module. Loads the
 * whole file into memory on `fsOpen` — ONNX bundle files under a few
 * hundred MB fit comfortably, and this keeps the offset bookkeeping
 * trivial (Node's `readSync` current-offset semantics are messy when
 * we hold the fd across many small reads).
 *
 * The browser lane will grow a parallel `createFetchFsProvider(mounts)`
 * with the same shape, backed by `fetch()` for HTTPS bundle URLs or
 * OPFS for local ones. hosts.js binds to the shape, not to Node.
 */
export function createNodeFsProvider(mounts) {
  // Lazy require of node:fs so this file loads in a browser without
  // synthetic `fs` polyfills. If a browser caller ever invokes an
  // `fsOpen` here, they'll trip the throw below — but they wouldn't
  // have set up mounts anyway.
  let _fs = null;
  function fs() {
    if (_fs) return _fs;
    try {
      _fs = require('node:fs');
    } catch {
      // Fall back to ESM dynamic import (Vite / native ESM).
      throw FsHostError.internal(
        'createNodeFsProvider: `node:fs` unavailable — this provider only works in Node',
      );
    }
    return _fs;
  }

  // If we're running as an ES module (import.meta.url is set), the
  // sync `require('node:fs')` above may not work. Precompute a
  // fallback via dynamic import at first use; but for the codepaths
  // we actually take, top-of-module `import` is cleaner. We do
  // require here only as a very cheap fallback; the exported
  // `createNodeFsProviderFromModule(fsModule, mounts)` skips this.
  return createNodeFsProviderFromModule(fs, mounts);
}

/**
 * Preferred constructor when the caller already holds the `node:fs`
 * module (e.g. from `import * as fs from 'node:fs'`). Accepts either
 * the module object directly or a `() => fsModule` getter.
 */
export function createNodeFsProviderFromModule(fsOrGetter, mounts) {
  const getFs = typeof fsOrGetter === 'function' ? fsOrGetter : () => fsOrGetter;
  const normalizedMounts = (mounts || []).map((m) => ({
    virtualPath: normalizeVirtual(m.virtualPath),
    hostPath: m.hostPath,
    // Per-mount opt-in write bit. Defaults false — all existing
    // adopt callers pass model dirs as read-only. Set true for a
    // scratch/telemetry mount the guest is allowed to write into
    // (e.g. host_onnx_runtime_impl.cc's EP-register status blob;
    // see docs/bench-ort-adopt-howto.md and
    // docs/upstream/ort-session-profiling-scout.md).
    readWrite: !!m.readWrite,
  }));

  // fd table: entries are { hostPath, bytes: Uint8Array, offset: number, stat }
  // Preopens occupy ids 0..N-1; opened files start at 1000 to keep the
  // two ranges visibly disjoint in traces.
  const openTable = new Map();
  let nextFd = 1000;

  function resolvePreopen(dir) {
    if (typeof dir === 'bigint') dir = Number(dir);
    if (dir < 0 || dir >= normalizedMounts.length) {
      throw FsHostError.invalidArgument(
        `fs-open: dir handle ${dir} is not a preopen id (only ${normalizedMounts.length} preopen(s) configured)`,
      );
    }
    return normalizedMounts[dir];
  }

  function joinHost(basePath, rel) {
    // rel is guaranteed by the guest to be a relative path (the
    // wasi-p2-filesystem-cm shim strips the preopen prefix before
    // calling fs-open). Guard against `..` escapes anyway.
    const cleaned = rel.replace(/^\/+/, '');
    if (cleaned.split('/').some((seg) => seg === '..')) {
      throw FsHostError.permissionDenied(
        `fs-open: '..' segment rejected in path '${rel}'`,
      );
    }
    return `${basePath.replace(/\/+$/, '')}/${cleaned}`;
  }

  return {
    /** Mount table (side-channel, not part of the WIT surface). Used
     *  by `speech.js::synthesize`'s wall-19 pre-warm loop to enumerate
     *  ONNX model files that must have a warmed ORT session before the
     *  synchronous wasm call chain begins. */
    mounts: normalizedMounts.map((m) => ({ ...m })),
    /** Side-channel — enumerate `.onnx` files under every mount as
     *  `{ virtualPath, bytes }`. Node-only reference implementation;
     *  browser-lane providers must implement the same shape (or leave
     *  it undefined, in which case pre-warm is a no-op — see
     *  `speech.js`). */
    listOnnxModels() {
      const fsMod = getFs();
      const out = [];
      for (const m of normalizedMounts) {
        let entries;
        try {
          entries = fsMod.readdirSync(m.hostPath);
        } catch {
          continue;
        }
        for (const name of entries) {
          if (!name.toLowerCase().endsWith('.onnx')) continue;
          const abs = `${m.hostPath.replace(/\/+$/, '')}/${name}`;
          try {
            const bytes = new Uint8Array(fsMod.readFileSync(abs));
            out.push({
              virtualPath: `${m.virtualPath}/${name}`,
              hostPath: abs,
              bytes,
            });
          } catch {
            // Skip unreadable files silently — warm-up is best-effort.
          }
        }
      }
      return out;
    },
    preopenCount() {
      return normalizedMounts.length;
    },
    preopenName(index) {
      if (index < 0 || index >= normalizedMounts.length) return '';
      return normalizedMounts[index].virtualPath;
    },
    fsOpen(dir, path, flags) {
      // open-flags: bit 0 = read, 1 = write, 2 = create, 3 = truncate.
      const mount = resolvePreopen(dir);
      const wantsWrite = (flags & 0b1110) !== 0;
      if (wantsWrite && !mount.readWrite) {
        throw FsHostError.permissionDenied(
          `fs-open: mount ${mount.virtualPath} is read-only, refusing flags=0x${flags.toString(16)}`,
        );
      }
      const fsMod = getFs();
      const abs = joinHost(mount.hostPath, path);
      const wantsCreate = (flags & 0b0100) !== 0;
      const wantsTruncate = (flags & 0b1000) !== 0;
      let bytes;
      let stat;
      let dirty = false;
      try {
        stat = fsMod.statSync(abs);
        if (stat.isDirectory()) {
          const fd = nextFd++;
          openTable.set(fd, {
            hostPath: abs,
            bytes: new Uint8Array(0),
            offset: 0,
            stat: {
              kind: FS_KIND_DIRECTORY,
              sizeBytes: 0n,
              mtimeNs: BigInt(Math.round(stat.mtimeMs * 1_000_000)),
            },
          });
          return fd;
        }
        if (!stat.isFile()) {
          throw FsHostError.invalidArgument(
            `fs-open: '${abs}' is neither a regular file nor a directory`,
          );
        }
        bytes = wantsTruncate ? new Uint8Array(0) : new Uint8Array(fsMod.readFileSync(abs));
        if (wantsTruncate) dirty = true;
      } catch (e) {
        // ENOENT + O_CREAT → materialize an empty file (readWrite mount only).
        if (mount.readWrite && wantsCreate && e && e.code === 'ENOENT') {
          bytes = new Uint8Array(0);
          stat = { mtimeMs: Date.now() };
          dirty = true;
        } else {
          if (e instanceof FsHostError) throw e;
          throw mapNodeErrno(e);
        }
      }
      const fd = nextFd++;
      openTable.set(fd, {
        hostPath: abs,
        bytes,
        offset: 0,
        writable: mount.readWrite && wantsWrite,
        dirty,
        stat: {
          kind: FS_KIND_REGULAR_FILE,
          sizeBytes: BigInt(bytes.length),
          mtimeNs: BigInt(Math.round(stat.mtimeMs * 1_000_000)),
        },
      });
      return fd;
    },
    fsRead(fd, maxLen) {
      const entry = openTable.get(Number(fd));
      if (!entry) {
        throw FsHostError.invalidArgument(`fs-read: unknown fd ${fd}`);
      }
      const remaining = entry.bytes.length - entry.offset;
      if (remaining <= 0) return new Uint8Array(0);
      const take = Math.min(remaining, Number(maxLen) >>> 0);
      const chunk = entry.bytes.subarray(entry.offset, entry.offset + take);
      entry.offset += take;
      // Slice into a fresh backing buffer — the caller lists it back
      // to the guest, which may keep it live past our next mutation.
      return new Uint8Array(chunk);
    },
    /**
     * POSIX-pread: read `maxLen` bytes at absolute `offset` without
     * advancing the fd's sequential offset. `offset` may exceed
     * `bytes.length` (returns empty). Beyond-EOF returns a short
     * read. See the FsProvider typedef header for the wasi-rs
     * provenance.
     */
    fsPread(fd, offset, maxLen) {
      const entry = openTable.get(Number(fd));
      if (!entry) {
        throw FsHostError.invalidArgument(`fs-pread: unknown fd ${fd}`);
      }
      const off = typeof offset === 'bigint' ? Number(offset) : Number(offset) >>> 0;
      const cap = Number(maxLen) >>> 0;
      if (off >= entry.bytes.length) return new Uint8Array(0);
      const take = Math.min(entry.bytes.length - off, cap);
      // Fresh backing buffer — same lifetime guarantee as fsRead.
      return new Uint8Array(entry.bytes.subarray(off, off + take));
    },
    /**
     * POSIX-pwrite. Honored only for fds opened against a
     * readWrite-flagged mount; other fds raise `permission-denied`.
     * Bytes land in an in-memory buffer; the actual disk write
     * happens on `fsClose` (batched so a burst of small pwrites
     * doesn't fsync per call).
     */
    fsPwrite(fd, offset, bytes) {
      const entry = openTable.get(Number(fd));
      if (!entry) {
        throw FsHostError.invalidArgument(`fs-pwrite: unknown fd ${fd}`);
      }
      if (!entry.writable) {
        throw FsHostError.permissionDenied('fs-pwrite: fd is read-only');
      }
      const off = typeof offset === 'bigint' ? Number(offset) : Number(offset) >>> 0;
      const inBytes = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
      const end = off + inBytes.length;
      if (end > entry.bytes.length) {
        // Grow the buffer to fit. Preserves existing bytes 0..len.
        const grown = new Uint8Array(end);
        grown.set(entry.bytes, 0);
        entry.bytes = grown;
      }
      entry.bytes.set(inBytes, off);
      entry.dirty = true;
      entry.stat.sizeBytes = BigInt(entry.bytes.length);
      // Eager flush; see the same comment on fsWrite for why we can't
      // wait for fs-close.
      try {
        getFs().writeFileSync(entry.hostPath, entry.bytes);
        entry.dirty = false;
      } catch (e) {
        if (e instanceof FsHostError) throw e;
        throw mapNodeErrno(e);
      }
      return inBytes.length >>> 0;
    },
    /**
     * Sequential write(fd, bytes) — appends at the fd's current
     * write offset (tracked separately from the read offset).
     * wasi-libc's `write(fd, buf, len)` is what wraps into this,
     * NOT `pwrite`. Same readWrite gate as fsPwrite.
     */
    fsWrite(fd, bytes) {
      const entry = openTable.get(Number(fd));
      if (!entry) {
        throw FsHostError.invalidArgument(`fs-write: unknown fd ${fd}`);
      }
      if (!entry.writable) {
        throw FsHostError.permissionDenied('fs-write: fd is read-only');
      }
      if (typeof entry.writeOffset !== 'number') entry.writeOffset = entry.bytes.length;
      const inBytes = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
      const off = entry.writeOffset;
      const end = off + inBytes.length;
      if (end > entry.bytes.length) {
        const grown = new Uint8Array(end);
        grown.set(entry.bytes, 0);
        entry.bytes = grown;
      }
      entry.bytes.set(inBytes, off);
      entry.writeOffset = end;
      entry.dirty = true;
      entry.stat.sizeBytes = BigInt(entry.bytes.length);
      // Flush eagerly on each write. wasi-libc under wasi-p2 doesn't
      // route the guest's close(fd) through the fs-close host primitive
      // (only fs-open + fs-write/fs-read fire); descriptor-drop happens
      // at wasi:filesystem/types-shim level and never reaches our
      // primitives router. Buffering-then-flush-on-close therefore
      // loses writes. Small telemetry writes (EP status blob) don't
      // need the throughput of batched flush; write-through keeps the
      // observable-on-disk semantic callers expect.
      try {
        getFs().writeFileSync(entry.hostPath, entry.bytes);
        entry.dirty = false;
      } catch (e) {
        if (e instanceof FsHostError) throw e;
        throw mapNodeErrno(e);
      }
      return inBytes.length >>> 0;
    },
    fsStat(fd) {
      const entry = openTable.get(Number(fd));
      if (!entry) {
        throw FsHostError.invalidArgument(`fs-stat: unknown fd ${fd}`);
      }
      return entry.stat;
    },
    fsClose(fd) {
      const nfd = Number(fd);
      const entry = openTable.get(nfd);
      if (!entry) {
        throw FsHostError.invalidArgument(`fs-close: unknown fd ${fd}`);
      }
      if (entry.writable && entry.dirty) {
        try {
          getFs().writeFileSync(entry.hostPath, entry.bytes);
        } catch (e) {
          openTable.delete(nfd);
          if (e instanceof FsHostError) throw e;
          throw mapNodeErrno(e);
        }
      }
      openTable.delete(nfd);
    },
  };
}

function normalizeVirtual(v) {
  if (!v) throw new Error('mount virtualPath must be non-empty');
  if (!v.startsWith('/')) throw new Error(`mount virtualPath must be absolute, got '${v}'`);
  // Strip trailing slash (except for the root itself).
  if (v.length > 1 && v.endsWith('/')) return v.slice(0, -1);
  return v;
}

/**
 * Browser-lane provider. Each mount is:
 *
 *   { virtualPath: '/models/inflect-nano',
 *     baseUrl: '/models/inflect-nano',   // fetch() prefix
 *     files: ['config.json', 'encoder.onnx', 'decoder.onnx'] }
 *
 * `create` prefetches every listed file (`fetch(baseUrl + '/' + name)`)
 * into memory before returning. `fsOpen` looks up the cached bytes,
 * `fsRead` slices them, `fsStat` reports REGULAR_FILE + size. Purely
 * synchronous once construction resolves — matches the fs-* router in
 * speech.js (`fsProvider.fsOpen(...)` is called sync).
 *
 * The comment on `createNodeFsProviderFromModule` above pre-declared
 * this pair. The browser lane is now live because the fs preopens are
 * how the Inflect speech workload discovers its `.onnx` bundle.
 *
 * @param {Array<{ virtualPath: string, baseUrl: string, files: string[] }>} mounts
 * @returns {Promise<FsProvider>}
 */
export async function createFetchFsProvider(mounts) {
  const normalizedMounts = (mounts || []).map((m) => ({
    virtualPath: normalizeVirtual(m.virtualPath),
    baseUrl: m.baseUrl.replace(/\/+$/, ''),
    files: [...(m.files || [])],
    xetNamespace: m.xetNamespace,
    onXetSeeded: typeof m.onXetSeeded === 'function' ? m.onXetSeeded : null,
    // Optional per-file preload: `Map<relPath, Uint8Array>` (or a
    // plain object of the same shape). Files listed here skip
    // both the HTTP fetch and the Xet seed (assumed already in
    // the CAS from whichever code path supplied them). Enables
    // warm-load flows where a probe-first read populated the map
    // from OPFS-cached bytes before this constructor ran.
    preloadedBytes: normalizePreloaded(m.preloadedBytes),
  }));

  function normalizePreloaded(input) {
    if (!input) return null;
    if (input instanceof Map) return input;
    // Plain object form: { "encoder.onnx": Uint8Array(...), ... }
    const m = new Map();
    for (const [k, v] of Object.entries(input)) {
      m.set(k.replace(/^\/+/, ''), v);
    }
    return m;
  }

  // Xet seeding is dynamic-imported so callers that don't opt in
  // don't pull the cognition-web wasm-bindgen surface. Resolves
  // lazily on the first mount that sets xetNamespace.
  let xetPutFn = null;
  async function xetPut(namespace, bytes) {
    if (!xetPutFn) {
      const mod = await import('./xet-model-fetch.js');
      xetPutFn = mod.putBytesIntoXet;
    }
    return xetPutFn({ namespace, bytes });
  }

  // Cache: relative-path (`encoder.onnx`) → Uint8Array. One flat map
  // per mount is enough — Inflect only reads leaf files, no dir walks.
  const caches = new Map(); // mount-index → Map<relPath, Uint8Array>

  await Promise.all(
    normalizedMounts.map(async (mount, idx) => {
      const cache = new Map();
      caches.set(idx, cache);
      for (const rel of mount.files) {
        const relClean = rel.replace(/^\/+/, '');
        const preload = mount.preloadedBytes && mount.preloadedBytes.get(relClean);
        if (preload) {
          // Warm-load path — bytes already in memory (typically
          // via a Xet CAS probe that read from OPFS). Skip fetch
          // and skip Xet seed (already there).
          cache.set(relClean, preload);
          continue;
        }
        const url = `${mount.baseUrl}/${relClean}`;
        const res = await fetch(url);
        if (!res.ok) {
          throw new Error(
            `createFetchFsProvider: fetch ${url} failed: ${res.status} ${res.statusText}`,
          );
        }
        const bytes = new Uint8Array(await res.arrayBuffer());
        cache.set(relClean, bytes);
        // Best-effort Xet seed. A seed failure is logged but MUST
        // NOT abort the fs provider construction — the fetched
        // bytes are already in memory and usable; Xet is a
        // sibling-share / warm-load optimization only.
        if (mount.xetNamespace) {
          try {
            const digest = await xetPut(mount.xetNamespace, bytes);
            if (mount.onXetSeeded) mount.onXetSeeded(rel, digest, bytes.length);
          } catch (e) {
            // eslint-disable-next-line no-console
            console.warn(`createFetchFsProvider: xet seed ${url} failed:`, e);
          }
        }
      }
    }),
  );

  // fd table entry: { mountIdx, relPath, bytes, offset }
  const openTable = new Map();
  let nextFd = 1000;

  function resolvePreopen(dir) {
    if (typeof dir === 'bigint') dir = Number(dir);
    if (dir < 0 || dir >= normalizedMounts.length) {
      throw FsHostError.invalidArgument(
        `fs-open: dir handle ${dir} is not a preopen id (only ${normalizedMounts.length} preopen(s) configured)`,
      );
    }
    return dir;
  }

  return {
    mounts: normalizedMounts,
    // Enumerate `.onnx` files across every mount as
    // `{ virtualPath, bytes }`. Consumed by `speech.js::warmupOrtSessions`
    // — it calls `warmupSession(model.bytes)` for each entry to
    // populate the ORT session cache BEFORE the sync
    // `Session.load(bytes)` call fires inside the wasm chain.
    // Matches the Node-lane provider's shape at line ~205.
    listOnnxModels() {
      const out = [];
      for (let i = 0; i < normalizedMounts.length; i++) {
        const mount = normalizedMounts[i];
        const cache = caches.get(i);
        for (const [rel, bytes] of cache) {
          if (!rel.toLowerCase().endsWith('.onnx')) continue;
          out.push({
            virtualPath: `${mount.virtualPath}/${rel}`,
            bytes,
          });
        }
      }
      return out;
    },
    preopenCount() { return normalizedMounts.length; },
    preopenName(index) {
      if (index < 0 || index >= normalizedMounts.length) return '';
      return normalizedMounts[index].virtualPath;
    },
    fsOpen(dir, path, _flags) {
      const mountIdx = resolvePreopen(dir);
      const rel = String(path).replace(/^\/+/, '');

      // Dir-open on the preopen root (path '.' or ''): wasi-libc opens
      // the preopen dir to verify it exists before any leaf reads.
      if (rel === '' || rel === '.') {
        const fd = nextFd++;
        openTable.set(fd, { mountIdx, rel: '.', isDir: true });
        return fd;
      }

      const cache = caches.get(mountIdx);
      const bytes = cache.get(rel);
      if (!bytes) {
        throw FsHostError.notFound(
          `fs-open: no cached file '${rel}' in mount '${normalizedMounts[mountIdx].virtualPath}' `
          + `(known: ${[...cache.keys()].slice(0, 5).join(', ') || 'none'}…)`,
        );
      }
      const fd = nextFd++;
      openTable.set(fd, { mountIdx, rel, bytes, offset: 0, isDir: false });
      return fd;
    },
    fsRead(fd, maxLen) {
      const entry = openTable.get(fd);
      if (!entry) throw FsHostError.invalidArgument(`fs-read: unknown fd ${fd}`);
      if (entry.isDir) {
        throw FsHostError.invalidArgument(`fs-read: fd ${fd} is a directory`);
      }
      const remaining = entry.bytes.length - entry.offset;
      const take = Math.min(remaining, maxLen);
      const out = new Uint8Array(entry.bytes.subarray(entry.offset, entry.offset + take));
      entry.offset += take;
      return out;
    },
    /**
     * POSIX-pread against the prefetched byte cache. Absolute offset;
     * does NOT advance the fd's sequential offset. Beyond-EOF returns
     * a short read (empty if `offset >= bytes.length`). Directories
     * cannot be pread — matches the fsRead behaviour above.
     */
    fsPread(fd, offset, maxLen) {
      const entry = openTable.get(fd);
      if (!entry) throw FsHostError.invalidArgument(`fs-pread: unknown fd ${fd}`);
      if (entry.isDir) {
        throw FsHostError.invalidArgument(`fs-pread: fd ${fd} is a directory`);
      }
      const off = typeof offset === 'bigint' ? Number(offset) : Number(offset) >>> 0;
      const cap = Number(maxLen) >>> 0;
      if (off >= entry.bytes.length) return new Uint8Array(0);
      const take = Math.min(entry.bytes.length - off, cap);
      return new Uint8Array(entry.bytes.subarray(off, off + take));
    },
    /**
     * POSIX-pwrite. Fetch-backed mounts are read-only; raises
     * `permission-denied` to mirror fs-write / the Node provider.
     */
    fsPwrite(_fd, _offset, _bytes) {
      throw FsHostError.permissionDenied(
        'fs-pwrite: fetch-backed mount is read-only',
      );
    },
    fsStat(fd) {
      const entry = openTable.get(fd);
      if (!entry) throw FsHostError.invalidArgument(`fs-stat: unknown fd ${fd}`);
      if (entry.isDir) {
        return { kind: FS_KIND_DIRECTORY, sizeBytes: 0n, mtimeNs: 0n };
      }
      return {
        kind: FS_KIND_REGULAR_FILE,
        sizeBytes: BigInt(entry.bytes.length),
        mtimeNs: 0n,
      };
    },
    fsClose(fd) {
      if (!openTable.delete(fd)) {
        throw FsHostError.invalidArgument(`fs-close: unknown fd ${fd}`);
      }
    },
  };
}

/** Empty provider — advertises zero preopens; every fs-* raises `not-found`. */
export function createNullFsProvider() {
  return {
    mounts: [],
    listOnnxModels() { return []; },
    preopenCount() { return 0; },
    preopenName() { return ''; },
    fsOpen() {
      throw FsHostError.notFound(
        'fs-open: no fs provider configured (call configureRuntimePipeline({ fsProvider }) before boot)',
      );
    },
    fsRead() { throw FsHostError.notFound('fs-read: no fs provider configured'); },
    fsPread() { throw FsHostError.notFound('fs-pread: no fs provider configured'); },
    fsPwrite() { throw FsHostError.notFound('fs-pwrite: no fs provider configured'); },
    fsStat() { throw FsHostError.notFound('fs-stat: no fs provider configured'); },
    fsClose() { throw FsHostError.notFound('fs-close: no fs provider configured'); },
  };
}
