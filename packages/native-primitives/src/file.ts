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

import { decodeFrame, encodeFrame } from '@wasmos/codec'
import type { ComponentValue } from '@wasmos/codec'
import type { WasmcmRegistration, WasmcmRouter } from './types.js'

const INTERFACE_NAME = 'wasmos:native/file@0.1.0'

// ── Pluggable backing provider ──────────────────────────────────────

export interface FileInfo {
  readonly kind: 'regular-file' | 'directory'
  readonly size: bigint
  /** Last-modified time in nanoseconds since Unix epoch, or 0n. */
  readonly mtimeNs: bigint
}

export interface FileBackend {
  /** Return the preopen path labels in index order. */
  listPreopens(): string[]
  /** Open a file.  Rejects with a tagged error on failure. */
  open(preopenIndex: number, path: string, write: boolean): Promise<FileOpenedFile>
}

export interface FileOpenedFile {
  read(offset: bigint, max: bigint): Promise<Uint8Array>
  write(offset: bigint, bytes: Uint8Array): Promise<bigint>
  stat(): Promise<FileInfo>
  close(): Promise<void>
}

/** Error thrown by backend ops; mapped to a WIT error-code variant. */
export class FileError extends Error {
  readonly kind: 'not-found' | 'permission-denied' | 'invalid-arg' | 'io-error' | 'bad-handle'
  constructor(kind: FileError['kind'], message: string) {
    super(message)
    this.name = 'FileError'
    this.kind = kind
  }
}

// ── Node fs.promises backend ────────────────────────────────────────

import { open as fsOpen, mkdir as fsMkdir, stat as fsStat } from 'node:fs/promises'
import type { FileHandle } from 'node:fs/promises'
import { dirname, join, resolve as resolvePath } from 'node:path'

/**
 * Real file-system backend using Node's `fs.promises`.  Each preopen
 * entry maps a label (e.g. "/models") to an absolute path on disk.
 * Writes auto-create parent directories.
 */
export function createFileNativeBackend(opts: {
  /** Label → absolute path on disk.  E.g. {"/models": "/var/cache/models"}. */
  preopens: Record<string, string>
}): FileBackend {
  const labels = Object.keys(opts.preopens)
  const roots = Object.values(opts.preopens).map((p) => resolvePath(p))

  const getPreopenRoot = (idx: number): string => {
    if (idx < 0 || idx >= labels.length) {
      throw new FileError('invalid-arg', `preopen index ${idx} out of range (0..${labels.length - 1})`)
    }
    return roots[idx]!
  }

  return {
    listPreopens: () => labels.slice(),
    async open(preopenIndex, path, write) {
      const root = getPreopenRoot(preopenIndex)
      if (!path || path === '/') {
        throw new FileError('invalid-arg', 'open: empty path')
      }
      // Normalize + confine to preopen.  Reject '..' segments that
      // escape; a bare '..' as a segment never leaves the root
      // because we resolve against the root first.
      const resolved = resolvePath(root, path)
      if (!resolved.startsWith(root)) {
        throw new FileError('permission-denied', `open: ${path}: escapes preopen`)
      }
      if (write) {
        await fsMkdir(dirname(resolved), { recursive: true })
      }
      let handle: FileHandle
      try {
        handle = await fsOpen(resolved, write ? 'a+' : 'r')
      } catch (e) {
        const code = (e as NodeJS.ErrnoException).code
        if (code === 'ENOENT') {
          throw new FileError('not-found', `open: ${path}: not found`)
        }
        if (code === 'EACCES' || code === 'EPERM') {
          throw new FileError('permission-denied', `open: ${path}: ${code}`)
        }
        throw new FileError('io-error', `open: ${path}: ${(e as Error).message}`)
      }
      return new NativeOpenedFile(handle, resolved, write)
    },
  }
}

class NativeOpenedFile implements FileOpenedFile {
  readonly #handle: FileHandle
  readonly #path: string
  readonly #writable: boolean

  constructor(handle: FileHandle, path: string, writable: boolean) {
    this.#handle = handle
    this.#path = path
    this.#writable = writable
  }

  async read(offset: bigint, max: bigint): Promise<Uint8Array> {
    const n = Number(max)
    if (n === 0) return new Uint8Array()
    const buf = new Uint8Array(n)
    const { bytesRead } = await this.#handle.read(buf, 0, n, Number(offset))
    return buf.subarray(0, bytesRead)
  }

  async write(offset: bigint, bytes: Uint8Array): Promise<bigint> {
    if (!this.#writable) {
      throw new FileError('permission-denied', 'write: file opened read-only')
    }
    const { bytesWritten } = await this.#handle.write(bytes, 0, bytes.length, Number(offset))
    return BigInt(bytesWritten)
  }

  async stat(): Promise<FileInfo> {
    const s = await this.#handle.stat()
    return {
      kind: s.isDirectory() ? 'directory' : 'regular-file',
      size: BigInt(s.size),
      mtimeNs: BigInt(s.mtimeMs) * 1_000_000n,
    }
  }

  async close(): Promise<void> {
    await this.#handle.close()
  }
}

// Keep an unused silence suppression for the imported helpers if any
// linting rule complains about unused imports when the native backend
// is tree-shaken.
void join

// ── In-memory backend (for tests + Node) ────────────────────────────

/**
 * In-memory OPFS stand-in.  Each preopen is a map of relative path
 * → bytes.  Writes are visible to subsequent reads on the same
 * instance.  Does NOT persist.
 */
export function createFileMemoryBackend(opts: {
  preopens: { label: string; files: Record<string, Uint8Array> }[]
}): FileBackend {
  const preopens = opts.preopens.map((p) => ({
    label: p.label,
    files: new Map(Object.entries(p.files)),
  }))
  return {
    listPreopens: () => preopens.map((p) => p.label),
    async open(preopenIndex, path, write) {
      const po = preopens[preopenIndex]
      if (!po) {
        throw new FileError('invalid-arg', `preopen index ${preopenIndex} out of range`)
      }
      const normalized = path.replace(/^\/+/, '')
      let bytes = po.files.get(normalized)
      if (!bytes) {
        if (!write) {
          throw new FileError('not-found', `open: ${path}: not found in '${po.label}'`)
        }
        bytes = new Uint8Array()
        po.files.set(normalized, bytes)
      }
      return new MemoryOpenedFile(po.files, normalized, bytes, write)
    },
  }
}

class MemoryOpenedFile implements FileOpenedFile {
  #files: Map<string, Uint8Array>
  #name: string
  #bytes: Uint8Array
  #writable: boolean
  constructor(files: Map<string, Uint8Array>, name: string, bytes: Uint8Array, writable: boolean) {
    this.#files = files
    this.#name = name
    this.#bytes = bytes
    this.#writable = writable
  }
  async read(offset: bigint, max: bigint): Promise<Uint8Array> {
    const start = Number(offset)
    const end = Math.min(this.#bytes.length, start + Number(max))
    if (start >= this.#bytes.length) return new Uint8Array()
    return this.#bytes.slice(start, end)
  }
  async write(offset: bigint, bytes: Uint8Array): Promise<bigint> {
    if (!this.#writable) throw new FileError('permission-denied', 'write: read-only')
    const start = Number(offset)
    const newLen = Math.max(this.#bytes.length, start + bytes.length)
    if (newLen > this.#bytes.length) {
      const grown = new Uint8Array(newLen)
      grown.set(this.#bytes)
      this.#bytes = grown
    }
    this.#bytes.set(bytes, start)
    this.#files.set(this.#name, this.#bytes)
    return BigInt(bytes.length)
  }
  async stat(): Promise<FileInfo> {
    return { kind: 'regular-file', size: BigInt(this.#bytes.length), mtimeNs: 0n }
  }
  async close(): Promise<void> {
    // No-op for in-memory.
  }
}

// ── Registration ────────────────────────────────────────────────────

export interface FileOptions {
  backend: FileBackend
}

const ERROR_CODE_TAGS: readonly FileError['kind'][] = [
  'not-found',
  'permission-denied',
  'invalid-arg',
  'io-error',
  'bad-handle',
]

function errorToVariant(e: FileError): ComponentValue {
  const idx = ERROR_CODE_TAGS.indexOf(e.kind)
  const payload: ComponentValue | null = e.kind === 'io-error'
    ? { tag: 'string', val: e.message }
    : null
  return {
    tag: 'variant',
    caseIndex: idx >= 0 ? idx : 3,
    caseName: e.kind,
    payload,
  }
}

function bytesToListU8(bytes: Uint8Array): ComponentValue {
  return {
    tag: 'list',
    items: Array.from(bytes, (b) => ({ tag: 'u8' as const, val: b })),
  }
}

function extractBytes(arg: ComponentValue | undefined): Uint8Array {
  if (!arg || arg.tag !== 'list') return new Uint8Array()
  return new Uint8Array(arg.items.map((it) => (it as { val: number }).val & 0xff))
}

function extractU64(arg: ComponentValue | undefined): bigint {
  if (!arg) return 0n
  if (arg.tag === 'u64' || arg.tag === 's64') return arg.val
  if ('val' in arg) {
    const v = (arg as { val: unknown }).val
    if (typeof v === 'bigint') return v
    if (typeof v === 'number') return BigInt(v)
  }
  return 0n
}

function extractU32(arg: ComponentValue | undefined): number {
  if (!arg) return 0
  if (arg.tag === 'u32' || arg.tag === 's32') return arg.val
  return 0
}

function extractString(arg: ComponentValue | undefined): string {
  if (arg?.tag === 'string') return arg.val
  return ''
}

function extractBool(arg: ComponentValue | undefined): boolean {
  return arg?.tag === 'bool' ? arg.val : false
}

function extractHandle(arg: ComponentValue | undefined): number {
  if (!arg) return 0
  if (arg.tag === 'own' || arg.tag === 'borrow') return arg.handle
  return 0
}

export function createFileRegistration(opts: FileOptions): WasmcmRegistration {
  const { backend } = opts
  const handles = new Map<number, FileOpenedFile>()
  let nextHandle = 1

  const router: WasmcmRouter = async (
    funcIdx: number,
    argsFrame: Uint8Array,
  ): Promise<Uint8Array> => {
    const args = decodeFrame(argsFrame)
    try {
      switch (funcIdx) {
        case 0: {  // list-preopens -> list<string>
          const labels = backend.listPreopens()
          return encodeFrame([
            {
              tag: 'list',
              items: labels.map((s) => ({ tag: 'string', val: s })),
            },
          ])
        }
        case 1: {  // open(preopen-index: u32, path: string, write: bool) -> result<file-handle, error-code>
          const preopenIndex = extractU32(args[0])
          const path = extractString(args[1])
          const write = extractBool(args[2])
          const file = await backend.open(preopenIndex, path, write)
          const h = nextHandle++
          handles.set(h, file)
          return encodeFrame([
            {
              tag: 'result',
              ok: true,
              payload: { tag: 'own', handle: h },
            },
          ])
        }
        case 2: {  // read(handle: borrow<file-handle>, offset: u64, max: u64) -> result<list<u8>, error-code>
          const h = extractHandle(args[0])
          const offset = extractU64(args[1])
          const max = extractU64(args[2])
          const file = handles.get(h)
          if (!file) throw new FileError('bad-handle', `read: unknown handle ${h}`)
          const bytes = await file.read(offset, max)
          return encodeFrame([
            {
              tag: 'result',
              ok: true,
              payload: bytesToListU8(bytes),
            },
          ])
        }
        case 3: {  // write(handle, offset: u64, bytes: list<u8>) -> result<u64, error-code>
          const h = extractHandle(args[0])
          const offset = extractU64(args[1])
          const bytes = extractBytes(args[2])
          const file = handles.get(h)
          if (!file) throw new FileError('bad-handle', `write: unknown handle ${h}`)
          const n = await file.write(offset, bytes)
          return encodeFrame([
            {
              tag: 'result',
              ok: true,
              payload: { tag: 'u64', val: n },
            },
          ])
        }
        case 4: {  // stat(handle) -> result<stat-record, error-code>
          const h = extractHandle(args[0])
          const file = handles.get(h)
          if (!file) throw new FileError('bad-handle', `stat: unknown handle ${h}`)
          const info = await file.stat()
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
          ])
        }
        case 5: {  // [resource-drop]file-handle (implicit)
          const h = extractHandle(args[0])
          const file = handles.get(h)
          if (file) {
            handles.delete(h)
            void file.close()
          }
          return encodeFrame([])
        }
        default:
          throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range`)
      }
    } catch (e) {
      if (e instanceof FileError) {
        return encodeFrame([
          {
            tag: 'result',
            ok: false,
            payload: errorToVariant(e),
          },
        ])
      }
      throw e
    }
  }

  return {
    interfaceName: INTERFACE_NAME,
    numFuncs: 6,  // 5 declared + 1 implicit resource-drop
    makeRouter: () => router,
  }
}
