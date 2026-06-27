// spill-store-memory.js — in-memory implementation of the
// `df:runtime/spill-store@0.1.0` WIT interface.
//
// Used by the Node-side smoke test and as a fallback for browsers
// that don't support OPFS SyncAccessHandle. For real OPFS-backed
// spill in browser, see `spill-store-opfs.js`.
//
// The host wasm only calls these from within a `df_browser_session_*`
// API call; ABI matches the wit-bindgen-generated trampolines exactly.

const blobs = new Map(); // u32 → Uint8Array
let nextId = 1;
let residentTotal = 0;
// Lifetime counters — `residentTotal` swings back to 0 after the
// engine drops the blobs it stored during a query, so it's a poor
// signal for "did the spill path engage". Lifetime counters survive
// across queries within a session and are the right thing to look at.
let lifetimeStores = 0;
let lifetimeBytesStored = 0;
let lifetimeLoads = 0;
let lifetimeDrops = 0;

export function lifetimeStats() {
  return {
    lifetimeStores,
    lifetimeBytesStored,
    lifetimeLoads,
    lifetimeDrops,
    currentResidentBytes: residentTotal,
    currentBlobs: blobs.size,
  };
}

export function storeBlob(bytes) {
  // jco hands us a Uint8Array; copy it because the underlying buffer
  // is reused across calls (it's a slice of the wasm linear memory
  // until jco copies it out).
  const owned = new Uint8Array(bytes);
  const id = nextId++;
  blobs.set(id, owned);
  residentTotal += owned.byteLength;
  lifetimeStores++;
  lifetimeBytesStored += owned.byteLength;
  return id;
}

export function loadBlob(id) {
  const b = blobs.get(id);
  if (!b) throw `blob ${id} not found`;
  lifetimeLoads++;
  return b;
}

export function dropBlob(id) {
  const b = blobs.get(id);
  if (b) {
    residentTotal -= b.byteLength;
    blobs.delete(id);
    lifetimeDrops++;
  }
}

export function residentBytes() {
  return BigInt(residentTotal);
}
