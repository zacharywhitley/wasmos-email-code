/**
 * Phase 4.2 — IndexedDB `wasmos:browser-opfs` backend.
 *
 * Alternative implementation of the `OpfsBackend` seam using
 * IndexedDB.  Useful when the composed artifact needs more than the
 * ~1 GiB OPFS quota the browser enforces on OPFS, or when the host
 * wants a flat keyed blob store rather than real OPFS semantics.
 *
 * Each (preopenIndex, path) tuple is one record in the object store.
 * Writes buffer in memory while the file is open, then flush on
 * `close()` to keep the IndexedDB round-trip count bounded.
 *
 * The IndexedDB access is written directly against the browser API
 * (no `idb` wrapper dep).  Call sites that already use `idb` or a
 * sibling store can pass their own `OpfsBackend` instead.
 */
import { OpfsError, type OpfsBackend, type OpfsFileInfo, type OpfsOpenedFile } from './opfs.js'

const DEFAULT_DB_NAME = 'wasmos-browser-opfs'
const DEFAULT_STORE = 'files'
const SCHEMA_VERSION = 1

interface StoredFile {
  bytes: Uint8Array
  mtimeNs: bigint
}

async function openDb(dbName: string, storeName: string): Promise<IDBDatabase> {
  return await new Promise((resolve, reject) => {
    const req = indexedDB.open(dbName, SCHEMA_VERSION)
    req.onupgradeneeded = () => {
      const db = req.result
      if (!db.objectStoreNames.contains(storeName)) {
        db.createObjectStore(storeName)
      }
    }
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error ?? new Error('indexedDB.open failed'))
  })
}

function tx<T>(
  db: IDBDatabase,
  storeName: string,
  mode: IDBTransactionMode,
  op: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
  return new Promise((resolve, reject) => {
    const t = db.transaction(storeName, mode)
    const store = t.objectStore(storeName)
    const req = op(store)
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error ?? new Error('idb tx failed'))
  })
}

export interface OpfsIdbOptions {
  /** Preopen labels in index order.  E.g. ['/models', '/inputs']. */
  preopens: string[]
  /** IndexedDB database name.  Default: 'wasmos-browser-opfs'. */
  dbName?: string
  /** Object-store name.  Default: 'files'. */
  storeName?: string
}

export function createOpfsIdbBackend(opts: OpfsIdbOptions): OpfsBackend {
  const dbName = opts.dbName ?? DEFAULT_DB_NAME
  const storeName = opts.storeName ?? DEFAULT_STORE
  const preopens = [...opts.preopens]
  let dbPromise: Promise<IDBDatabase> | null = null
  const getDb = (): Promise<IDBDatabase> => {
    if (!dbPromise) dbPromise = openDb(dbName, storeName)
    return dbPromise
  }

  const key = (idx: number, path: string): string => `${idx}/${path}`

  const load = async (k: string): Promise<StoredFile | undefined> => {
    const db = await getDb()
    return await tx(db, storeName, 'readonly', (s) => s.get(k) as IDBRequest<StoredFile>)
  }

  const save = async (k: string, record: StoredFile): Promise<void> => {
    const db = await getDb()
    await tx(db, storeName, 'readwrite', (s) => s.put(record, k))
  }

  return {
    listPreopens(): string[] {
      return [...preopens]
    },
    async open(preopenIndex: number, path: string, write: boolean): Promise<OpfsOpenedFile> {
      if (preopenIndex < 0 || preopenIndex >= preopens.length) {
        throw new OpfsError('invalid-arg', `preopen index ${preopenIndex} out of range`)
      }
      const k = key(preopenIndex, path)
      let record = await load(k)
      if (!record) {
        if (!write) throw new OpfsError('not-found', `${path} not found`)
        record = { bytes: new Uint8Array(), mtimeNs: 0n }
      }
      let bytes = record.bytes
      let dirty = false
      let closed = false

      return {
        async read(offset: bigint, max: bigint): Promise<Uint8Array> {
          if (closed) throw new OpfsError('bad-handle', 'read after close')
          const off = Number(offset)
          const n = Number(max)
          if (off < 0 || n < 0) throw new OpfsError('invalid-arg', 'negative offset or max')
          const end = Math.min(bytes.length, off + n)
          return off >= bytes.length ? new Uint8Array() : bytes.slice(off, end)
        },
        async write(offset: bigint, buf: Uint8Array): Promise<bigint> {
          if (closed) throw new OpfsError('bad-handle', 'write after close')
          const off = Number(offset)
          const need = off + buf.length
          if (need > bytes.length) {
            const grown = new Uint8Array(need)
            grown.set(bytes)
            bytes = grown
          }
          bytes.set(buf, off)
          dirty = true
          return BigInt(buf.length)
        },
        async stat(): Promise<OpfsFileInfo> {
          return {
            kind: 'regular-file',
            size: BigInt(bytes.length),
            mtimeNs: record?.mtimeNs ?? 0n,
          }
        },
        async close(): Promise<void> {
          if (closed) return
          closed = true
          if (dirty) {
            await save(k, { bytes, mtimeNs: BigInt(Date.now()) * 1_000_000n })
          }
        },
      }
    },
  }
}
