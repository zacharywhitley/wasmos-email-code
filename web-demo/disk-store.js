/**
 * Pluggable disk image storage.
 *
 * Interface — every backend implements:
 *   list()              → [{ name, size, created, modified }]
 *   load(name)          → { name, size, data: Uint8Array, created, modified } | null
 *   save(name, data)    → void     (data: Uint8Array)
 *   create(name, size)  → { name, size }
 *   remove(name)        → void
 *   id                  → string   (backend identifier)
 *
 * Backends:
 *   IndexedDBBackend    — browser-local (default)
 *   MemoryBackend       — ephemeral (testing / no persistence)
 *   (future) S3Backend, R2Backend, IrohBackend
 */

// ---- Active backend ----

let _backend = null

/** Get the active backend. */
export function backend() {
  if (!_backend) _backend = new IndexedDBBackend()
  return _backend
}

/** Set the active backend. */
export function setBackend(b) { _backend = b }

// ---- Convenience re-exports (delegate to active backend) ----

export function listDisks()         { return backend().list() }
export function loadDisk(name)      { return backend().load(name) }
export function saveDisk(name, data){ return backend().save(name, data) }
export function createDisk(name, sz){ return backend().create(name, sz) }
export function deleteDisk(name)    { return backend().remove(name) }

// ================================================================
// IndexedDB Backend
// ================================================================

const IDB_NAME = 'wasmmachine-disks'
const IDB_VERSION = 1
const IDB_STORE = 'disks'

export class IndexedDBBackend {
  get id() { return 'indexeddb' }

  _openDB() {
    return new Promise((resolve, reject) => {
      const req = indexedDB.open(IDB_NAME, IDB_VERSION)
      req.onupgradeneeded = () => {
        const db = req.result
        if (!db.objectStoreNames.contains(IDB_STORE)) {
          db.createObjectStore(IDB_STORE, { keyPath: 'name' })
        }
      }
      req.onsuccess = () => resolve(req.result)
      req.onerror = () => reject(req.error)
    })
  }

  async list() {
    const db = await this._openDB()
    return new Promise((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, 'readonly')
      const store = tx.objectStore(IDB_STORE)
      const req = store.getAll()
      req.onsuccess = () => {
        resolve(req.result.map(d => ({
          name: d.name, size: d.size,
          created: d.created, modified: d.modified,
        })))
      }
      req.onerror = () => reject(req.error)
    })
  }

  async load(name) {
    const db = await this._openDB()
    return new Promise((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, 'readonly')
      const store = tx.objectStore(IDB_STORE)
      const req = store.get(name)
      req.onsuccess = () => resolve(req.result || null)
      req.onerror = () => reject(req.error)
    })
  }

  async save(name, data) {
    const db = await this._openDB()
    const existing = await this.load(name)
    const now = new Date().toISOString()
    const record = {
      name, size: data.length, data,
      created: existing?.created || now,
      modified: now,
    }
    return new Promise((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, 'readwrite')
      const store = tx.objectStore(IDB_STORE)
      const req = store.put(record)
      req.onsuccess = () => resolve()
      req.onerror = () => reject(req.error)
    })
  }

  async create(name, sizeBytes) {
    await this.save(name, new Uint8Array(sizeBytes))
    return { name, size: sizeBytes }
  }

  async remove(name) {
    const db = await this._openDB()
    return new Promise((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, 'readwrite')
      const store = tx.objectStore(IDB_STORE)
      const req = store.delete(name)
      req.onsuccess = () => resolve()
      req.onerror = () => reject(req.error)
    })
  }
}

// ================================================================
// Memory Backend (ephemeral — testing, no persistence)
// ================================================================

export class MemoryBackend {
  constructor() { this._disks = new Map() }
  get id() { return 'memory' }

  async list() {
    return [...this._disks.values()].map(d => ({
      name: d.name, size: d.size,
      created: d.created, modified: d.modified,
    }))
  }

  async load(name) { return this._disks.get(name) || null }

  async save(name, data) {
    const existing = this._disks.get(name)
    const now = new Date().toISOString()
    this._disks.set(name, {
      name, size: data.length, data,
      created: existing?.created || now,
      modified: now,
    })
  }

  async create(name, sizeBytes) {
    await this.save(name, new Uint8Array(sizeBytes))
    return { name, size: sizeBytes }
  }

  async remove(name) { this._disks.delete(name) }
}

// ================================================================
// Remote Backend (template for S3, R2, Iroh, etc.)
// ================================================================

/**
 * Base class for remote storage backends.
 * Subclass and implement _fetch, _put, _delete, _list.
 *
 * Example:
 *   class S3Backend extends RemoteBackend {
 *     constructor(bucket, region) { super(`s3://${bucket}`); ... }
 *     async _list() { ... }
 *     async _fetch(name) { ... }
 *     async _put(name, data) { ... }
 *     async _delete(name) { ... }
 *   }
 */
export class RemoteBackend {
  constructor(endpoint) { this._endpoint = endpoint }
  get id() { return this._endpoint }

  // Subclass must implement:
  async _list()           { throw new Error('not implemented') }
  async _fetch(name)      { throw new Error('not implemented') }
  async _put(name, data)  { throw new Error('not implemented') }
  async _delete(name)     { throw new Error('not implemented') }

  async list() { return this._list() }

  async load(name) {
    const data = await this._fetch(name)
    if (!data) return null
    return { name, size: data.length, data, created: null, modified: null }
  }

  async save(name, data) { return this._put(name, data) }

  async create(name, sizeBytes) {
    await this.save(name, new Uint8Array(sizeBytes))
    return { name, size: sizeBytes }
  }

  async remove(name) { return this._delete(name) }
}
