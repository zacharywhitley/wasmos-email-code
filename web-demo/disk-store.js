/**
 * Browser-local disk image persistence via IndexedDB.
 *
 * Each disk is stored as:
 *   { name, size, data: Uint8Array, created, modified }
 */

const DB_NAME = 'wasmmachine-disks'
const DB_VERSION = 1
const STORE_NAME = 'disks'

function openDB() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB_NAME, DB_VERSION)
    req.onupgradeneeded = () => {
      const db = req.result
      if (!db.objectStoreNames.contains(STORE_NAME)) {
        db.createObjectStore(STORE_NAME, { keyPath: 'name' })
      }
    }
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error)
  })
}

/** List all stored disks (metadata only, no data). */
export async function listDisks() {
  const db = await openDB()
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readonly')
    const store = tx.objectStore(STORE_NAME)
    const req = store.getAll()
    req.onsuccess = () => {
      resolve(req.result.map(d => ({
        name: d.name,
        size: d.size,
        created: d.created,
        modified: d.modified,
      })))
    }
    req.onerror = () => reject(req.error)
  })
}

/** Load a disk image by name. Returns { name, size, data, created, modified } or null. */
export async function loadDisk(name) {
  const db = await openDB()
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readonly')
    const store = tx.objectStore(STORE_NAME)
    const req = store.get(name)
    req.onsuccess = () => resolve(req.result || null)
    req.onerror = () => reject(req.error)
  })
}

/** Save a disk image. data is Uint8Array. */
export async function saveDisk(name, data) {
  const db = await openDB()
  const existing = await loadDisk(name)
  const now = new Date().toISOString()
  const record = {
    name,
    size: data.length,
    data,
    created: existing?.created || now,
    modified: now,
  }
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite')
    const store = tx.objectStore(STORE_NAME)
    const req = store.put(record)
    req.onsuccess = () => resolve()
    req.onerror = () => reject(req.error)
  })
}

/** Create a new blank disk (zeroed). */
export async function createDisk(name, sizeBytes) {
  const data = new Uint8Array(sizeBytes)
  await saveDisk(name, data)
  return { name, size: sizeBytes }
}

/** Delete a disk by name. */
export async function deleteDisk(name) {
  const db = await openDB()
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite')
    const store = tx.objectStore(STORE_NAME)
    const req = store.delete(name)
    req.onsuccess = () => resolve()
    req.onerror = () => reject(req.error)
  })
}
