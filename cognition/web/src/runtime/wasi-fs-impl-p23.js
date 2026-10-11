// wasi:filesystem/{types,preopens}@0.2.3 JS routers.
//
// Backing: dispatches through the same fsProvider the wasip2:host/
// primitives router already uses — the plumbing lives in
// wasi-fs-impl.js. Only the WIT-verb layer sits in this module.
//
// # Slot order (verified via wasm-tools print's outer-world type 18
// # dump on wasi-nn-image-classify-litert.runtime.wasm — wit-bindgen
// # emits per composed-artifact declaration order, NOT the WIT source
// # order.)
//
// wasi:filesystem/preopens (1 func):
//   0. get-directories: func() -> list<tuple<own<descriptor>, string>>
//
// wasi:filesystem/types (16 funcs):
//   0. [method]descriptor.write-via-stream
//   1. [method]descriptor.append-via-stream
//   2. [method]descriptor.get-type
//   3. [method]descriptor.stat
//   4. filesystem-error-code
//   5. [method]descriptor.read-via-stream
//   6. [method]descriptor.get-flags
//   7. [method]descriptor.set-size
//   8. [method]descriptor.stat-at
//   9. [method]descriptor.open-at
//  10. [method]descriptor.metadata-hash
//  11. [method]descriptor.metadata-hash-at
//  12. [method]descriptor.sync
//  13. [method]descriptor.create-directory-at
//  14. [method]descriptor.rename-at
//  15. [method]descriptor.unlink-file-at
//
// # Descriptor handles
//
// The router mints descriptor handles from the fsProvider's `fsOpen`.
// A preopened directory gets a synthetic handle so `open-at` can
// resolve relative paths through fsProvider.
//
// # Read-via-stream
//
// Returns an input-stream backed by the file's bytes loaded eagerly
// through fsProvider.fsPread. LiteRT's typical model load path reads
// the whole .tflite this way. wasi-io-impl.js's
// `registerInMemoryInputStream` provides the input-stream backing.

import { decodeFrame, encodeFrame, val } from './codec.js';
import {
  FS_KIND_REGULAR_FILE,
  FS_KIND_DIRECTORY,
  FS_KIND_SYMLINK,
} from './wasi-fs-impl.js';
import { registerInMemoryInputStream } from './wasi-io-impl.js';

// ── Descriptor table ─────────────────────────────────────────────
//
// Each entry is either:
//   { kind: 'preopen', index: number, virtualPath: string }
//   { kind: 'fd',      fd: number, isDirectory: boolean }
//
// preopen entries are minted at get-directories time; `open-at` on a
// preopen resolves the requested path through fsProvider.fsOpen (dir
// preopen fd, path).

let _nextDescHandle = 1;
const _descriptors = new Map();

function mintDescriptor(entry) {
  const h = _nextDescHandle++;
  _descriptors.set(h, entry);
  return h;
}

function resolveDescriptor(handle) {
  const entry = _descriptors.get(handle >>> 0);
  if (!entry) {
    throw new Error(`wasi:filesystem/types: unknown descriptor handle ${handle}`);
  }
  return entry;
}

// ── error-code helpers ────────────────────────────────────────────
//
// wasi:filesystem/types.error-code has ~36 variants; we surface the
// small set the router actually raises. Missing variants are absorbed
// under `io` — matches libpreview1's fallback.

// error-code is an ENUM in the WIT (indices verified from the
// composed-.wasm outer-world type 18 dump). `val.enum()`-equivalent
// shape is `{ tag: 'enum', val: { case, caseIndex } }` — see
// codec.js TAG_ENUM.
const EC_ACCESS = 0;
const EC_INVALID = 12;
const EC_IO = 13;
const EC_IS_DIRECTORY = 14;
const EC_NO_ENTRY = 20;
const EC_NOT_DIRECTORY = 24;

function errCodeEnum(caseIndex, caseName) {
  return { tag: 'enum', val: { case: caseName, caseIndex } };
}

function mapFsError(e) {
  // FsHostError from wasi-fs-impl.js carries { errno, message }.
  const errno = e?.errno ?? '';
  switch (errno) {
    case 'ENOENT': return errCodeEnum(EC_NO_ENTRY, 'no-entry');
    case 'EACCES':
    case 'EPERM': return errCodeEnum(EC_ACCESS, 'access');
    case 'EISDIR': return errCodeEnum(EC_IS_DIRECTORY, 'is-directory');
    case 'ENOTDIR': return errCodeEnum(EC_NOT_DIRECTORY, 'not-directory');
    case 'EINVAL': return errCodeEnum(EC_INVALID, 'invalid');
    default: return errCodeEnum(EC_IO, 'io');
  }
}

// ── descriptor-type variant ──────────────────────────────────────

// descriptor-type is an ENUM (not variant) in the WIT.
function descriptorTypeEnum(kind) {
  // Enum order per WIT:
  //   0 unknown, 1 block-device, 2 character-device,
  //   3 directory, 4 fifo, 5 symbolic-link, 6 regular-file, 7 socket
  switch (kind) {
    case FS_KIND_REGULAR_FILE: return { tag: 'enum', val: { case: 'regular-file',  caseIndex: 6 } };
    case FS_KIND_DIRECTORY:    return { tag: 'enum', val: { case: 'directory',     caseIndex: 3 } };
    case FS_KIND_SYMLINK:      return { tag: 'enum', val: { case: 'symbolic-link', caseIndex: 5 } };
    default:                   return { tag: 'enum', val: { case: 'unknown',       caseIndex: 0 } };
  }
}

// ── descriptor-stat record ───────────────────────────────────────
//
// WIT:
//   record descriptor-stat {
//     type: descriptor-type,
//     link-count: link-count,        // u64
//     size: filesize,                 // u64
//     data-access-timestamp: option<datetime>,
//     data-modification-timestamp: option<datetime>,
//     status-change-timestamp: option<datetime>,
//   }
//
// datetime = { seconds: u64, nanoseconds: u32 }.

function datetimeFromNs(ns) {
  const bigNs = typeof ns === 'bigint' ? ns : BigInt(ns || 0);
  const seconds = bigNs / 1_000_000_000n;
  const nanoseconds = Number(bigNs % 1_000_000_000n);
  return val.record([
    ['seconds', val.u64(seconds)],
    ['nanoseconds', val.u32(nanoseconds)],
  ]);
}

function statRecordFromFsStat(fsStat) {
  return val.record([
    ['type', descriptorTypeEnum(fsStat.kind)],
    ['link-count', val.u64(1n)],
    ['size', val.u64(BigInt(fsStat.sizeBytes ?? 0))],
    ['data-access-timestamp', val.some(datetimeFromNs(fsStat.mtimeNs))],
    ['data-modification-timestamp', val.some(datetimeFromNs(fsStat.mtimeNs))],
    ['status-change-timestamp', val.some(datetimeFromNs(fsStat.mtimeNs))],
  ]);
}

// ── preopens router ──────────────────────────────────────────────

export function makeWasiFilesystemPreopensRouter(fsProvider) {
  return (funcIdx, _argsFrame) => {
    if (funcIdx === 0) {
      // get-directories → list<tuple<own<descriptor>, string>>
      const count = fsProvider.preopenCount();
      const entries = [];
      for (let i = 0; i < count; i += 1) {
        const virtualPath = fsProvider.preopenName(i);
        const handle = mintDescriptor({
          kind: 'preopen',
          index: i,
          virtualPath,
        });
        entries.push(val.tuple([val.own(handle), val.string(virtualPath)]));
      }
      return encodeFrame([val.list(entries)]);
    }
    throw new Error(`wasi:filesystem/preopens@0.2.3: no function at slot ${funcIdx}`);
  };
}

// ── types router ─────────────────────────────────────────────────

// Descriptor method dispatch table. `throw`s surface the exact slot
// so a runtime hit against an un-wired method is discoverable in the
// browser console.
export function makeWasiFilesystemTypesRouter(fsProvider) {
  // Handler impls — the slot table below wires each to its
  // composed-.wasm-declared slot index.
  const notWired = (name) => () => {
    throw new Error(`wasi:filesystem/types@0.2.3.${name} not wired`);
  };
  const readViaStream = (args) => {
    try {
      const handle = args[0]?.val >>> 0;
      const offset = Number(args[1]?.val ?? 0);
      const entry = resolveDescriptor(handle);
      if (entry.kind === 'preopen') {
        return encodeFrame([val.err(errCodeEnum(EC_IS_DIRECTORY, 'is-directory'))]);
      }
      const stat = fsProvider.fsStat(entry.fd);
      const size = Number(stat.sizeBytes);
      const remain = Math.max(0, size - offset);
      const bytes = fsProvider.fsPread(entry.fd, offset, remain);
      const streamHandle = registerInMemoryInputStream(bytes);
      return encodeFrame([val.ok(val.own(streamHandle))]);
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  const getFlags = (args) => {
    const handle = args[0]?.val >>> 0;
    try {
      resolveDescriptor(handle);
      // descriptor-flags is a WIT `flags` (bitfield) — wire form is
      // { tag: 'flags', val: string[] } (see codec.js TAG_FLAGS).
      return encodeFrame([val.ok({ tag: 'flags', val: ['read'] })]);
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  const getType = (args) => {
    const handle = args[0]?.val >>> 0;
    try {
      const entry = resolveDescriptor(handle);
      if (entry.kind === 'preopen') {
        return encodeFrame([val.ok(descriptorTypeEnum(FS_KIND_DIRECTORY))]);
      }
      const stat = fsProvider.fsStat(entry.fd);
      return encodeFrame([val.ok(descriptorTypeEnum(stat.kind))]);
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  const statSelf = (args) => {
    const handle = args[0]?.val >>> 0;
    try {
      const entry = resolveDescriptor(handle);
      if (entry.kind === 'preopen') {
        return encodeFrame([val.ok(val.record([
          ['type', descriptorTypeEnum(FS_KIND_DIRECTORY)],
          ['link-count', val.u64(1n)],
          ['size', val.u64(0n)],
          ['data-access-timestamp', val.none()],
          ['data-modification-timestamp', val.none()],
          ['status-change-timestamp', val.none()],
        ]))]);
      }
      const stat = fsProvider.fsStat(entry.fd);
      return encodeFrame([val.ok(statRecordFromFsStat(stat))]);
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  const statAt = (args) => {
    const handle = args[0]?.val >>> 0;
    const path = args[2]?.val;
    try {
      const entry = resolveDescriptor(handle);
      const dirFd = entry.kind === 'preopen'
        ? _preopenFd(fsProvider, entry.index)
        : entry.fd;
      const fd = fsProvider.fsOpen(dirFd, path, 0);
      try {
        const stat = fsProvider.fsStat(fd);
        return encodeFrame([val.ok(statRecordFromFsStat(stat))]);
      } finally {
        try { fsProvider.fsClose(fd); } catch { /* ignore */ }
      }
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  const openAt = (args) => {
    const parentHandle = args[0]?.val >>> 0;
    const path = args[2]?.val;
    try {
      const parent = resolveDescriptor(parentHandle);
      const dirFd = parent.kind === 'preopen'
        ? _preopenFd(fsProvider, parent.index)
        : parent.fd;
      const fd = fsProvider.fsOpen(dirFd, path, 0);
      const stat = fsProvider.fsStat(fd);
      const isDirectory = stat.kind === FS_KIND_DIRECTORY;
      const child = mintDescriptor({ kind: 'fd', fd, isDirectory });
      return encodeFrame([val.ok(val.own(child))]);
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  const metadataHash = (args) => {
    const handle = args[0]?.val >>> 0;
    try {
      const entry = resolveDescriptor(handle);
      let lower = 0n; let upper = 0n;
      if (entry.kind === 'fd') {
        const stat = fsProvider.fsStat(entry.fd);
        lower = BigInt(stat.sizeBytes ?? 0);
        upper = BigInt(stat.mtimeNs ?? 0);
      }
      return encodeFrame([val.ok(val.record([
        ['lower', val.u64(lower)],
        ['upper', val.u64(upper)],
      ]))]);
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  const metadataHashAt = (args) => {
    const handle = args[0]?.val >>> 0;
    const path = args[2]?.val;
    try {
      const entry = resolveDescriptor(handle);
      const dirFd = entry.kind === 'preopen'
        ? _preopenFd(fsProvider, entry.index)
        : entry.fd;
      const fd = fsProvider.fsOpen(dirFd, path, 0);
      try {
        const stat = fsProvider.fsStat(fd);
        return encodeFrame([val.ok(val.record([
          ['lower', val.u64(BigInt(stat.sizeBytes ?? 0))],
          ['upper', val.u64(BigInt(stat.mtimeNs ?? 0))],
        ]))]);
      } finally {
        try { fsProvider.fsClose(fd); } catch { /* ignore */ }
      }
    } catch (e) {
      return encodeFrame([val.err(mapFsError(e))]);
    }
  };
  // filesystem-error-code(borrow<error>) -> option<error-code>
  // wasi:io/error is opaque here — we return None (the caller
  // treats a missing mapping as generic i/o).
  const filesystemErrorCode = () => encodeFrame([val.none()]);

  // Slot table — per outer-world type 18 declaration order
  // (wasm-tools print). Slot indices MUST match the composed
  // .wasm's arity or wasmcm-runtime traps with
  // "canon-lower target func_idx=N exceeds ... num_funcs".
  const handlers = [
    /* 0 */ notWired('write-via-stream'),
    /* 1 */ notWired('append-via-stream'),
    /* 2 */ getType,
    /* 3 */ statSelf,
    /* 4 */ filesystemErrorCode,
    /* 5 */ readViaStream,
    /* 6 */ getFlags,
    /* 7 */ notWired('set-size'),
    /* 8 */ statAt,
    /* 9 */ openAt,
    /* 10 */ metadataHash,
    /* 11 */ metadataHashAt,
    /* 12 */ notWired('sync'),
    /* 13 */ notWired('create-directory-at'),
    /* 14 */ notWired('rename-at'),
    /* 15 */ notWired('unlink-file-at'),
  ];

  const slotNames = [
    'write-via-stream', 'append-via-stream', 'get-type', 'stat',
    'filesystem-error-code', 'read-via-stream', 'get-flags', 'set-size',
    'stat-at', 'open-at', 'metadata-hash', 'metadata-hash-at',
    'sync', 'create-directory-at', 'rename-at', 'unlink-file-at',
  ];
  const trace = process?.env?.WASI_FS_TRACE === '1';
  return (funcIdx, argsFrame) => {
    const handler = handlers[funcIdx];
    if (!handler) {
      throw new Error(`wasi:filesystem/types@0.2.3: no function at slot ${funcIdx}`);
    }
    const args = decodeFrame(argsFrame);
    if (trace) {
      // eslint-disable-next-line no-console
      console.error(`[wasi-fs] ${slotNames[funcIdx]}(${JSON.stringify(args, (k, v) => typeof v === 'bigint' ? String(v) + 'n' : v).slice(0, 200)})`);
    }
    const result = handler(args);
    if (trace) {
      // eslint-disable-next-line no-console
      console.error(`[wasi-fs] ${slotNames[funcIdx]} -> ${result.length} bytes`);
    }
    return result;
  };
}

// The fsProvider from wasi-fs-impl.js exposes preopens via
// `preopenCount()` + `preopenName(i)` but doesn't hand back a dir
// fd for a preopen. wasip2:host/primitives.fs-open takes `dir=0`
// as "resolve preopen roots"; per-index preopens map onto that
// convention. This helper preserves the interface — if the
// fsProvider grows a per-preopen fd API, swap here.
function _preopenFd(fsProvider, index) {
  return index; // fsOpen(dir, path) uses `dir` as the preopen index.
}
