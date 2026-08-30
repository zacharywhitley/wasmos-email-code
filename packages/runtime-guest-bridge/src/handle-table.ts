/**
 * Host-side resource handle table.
 *
 * The W1a emitter inlines a matching table into every generated
 * `.runtime-guest.mjs` so guest-exported resources have a JS-side
 * wrapper class registered against the u32 handle the runtime-guest
 * hands out on the wire. Two audiences want the same primitive at
 * runtime:
 *
 *   1. Guest-EXPORT wrapper classes (already covered by the inlined
 *      per-emit table — no bridge dependency).
 *   2. Host-IMPLEMENTED resources — when the host provider satisfies
 *      an imported resource type, the host owns the u32 handle space
 *      and needs its own table to map guest-issued handles to the
 *      backing JS object (a `WebSocket`, a `File`, an OPFS descriptor,
 *      etc.). This module is that reusable table.
 *
 * The API mirrors the inlined guest-side table's `insert / get /
 * remove / has` shape so downstream code that graduates a resource
 * from "host-only" to "guest-visible" doesn't rebuild against a
 * different contract. Handles are u32; slot 0 is reserved as the
 * "null" sentinel (matches the emitter's `const slots = [null]`
 * initialisation).
 */

/**
 * A dense-slotted handle table with free-list re-use.
 *
 * - Handles are strictly positive u32 (slot 0 is the null sentinel).
 * - {@link HandleTable.insert} returns the freshly-assigned handle.
 * - {@link HandleTable.remove} evicts the entry and enqueues the slot
 *   for re-use on the next {@link HandleTable.insert}.
 * - {@link HandleTable.get} throws when the handle is unknown; use
 *   {@link HandleTable.tryGet} for a non-throwing lookup.
 */
export interface HandleTable<T> {
  /** Register `value` under a new handle and return it. */
  insert(value: T): number;
  /** Look up `handle`. Throws if the slot is empty or out-of-range. */
  get(handle: number): T;
  /**
   * Look up `handle`. Returns `undefined` when the slot is empty or
   * out-of-range, instead of throwing.
   */
  tryGet(handle: number): T | undefined;
  /**
   * Evict `handle`, returning the previous value (or `null` when the
   * slot was already empty). Matches the emitter's inlined-table
   * shape for cross-audit ease.
   */
  remove(handle: number): T | null;
  /** True iff `handle` is a live entry. */
  has(handle: number): boolean;
  /** Number of live entries. */
  readonly size: number;
  /** Iterate live `[handle, value]` pairs in ascending handle order. */
  entries(): IterableIterator<[number, T]>;
  /** Evict every entry and reset the free-list. */
  clear(): void;
}

/**
 * Create a fresh handle table. The optional {@link onEvict} callback
 * runs after {@link HandleTable.remove} has evicted a live entry
 * (never for a double-drop); use it to release backing resources
 * (close a WebSocket, revoke a Blob URL, etc.) exactly once per
 * handle.
 */
export function createHandleTable<T>(opts?: {
  onEvict?: (handle: number, value: T) => void;
}): HandleTable<T> {
  // Slot 0 is the null sentinel; matches the emitter's inlined table
  // and the C-ABI convention (0 is never a valid resource handle).
  const slots: Array<T | null> = [null];
  const free: number[] = [];
  const onEvict = opts?.onEvict;
  let liveCount = 0;

  return {
    insert(value: T): number {
      if (value === null || value === undefined) {
        throw new TypeError(
          "runtime-guest-bridge: handle table refuses null/undefined entries",
        );
      }
      let handle: number;
      if (free.length > 0) {
        handle = free.pop()!;
        slots[handle] = value;
      } else {
        handle = slots.length;
        slots.push(value);
      }
      liveCount++;
      return handle;
    },
    get(handle: number): T {
      const v = safeGet(slots, handle);
      if (v === null || v === undefined) {
        throw new Error(
          `runtime-guest-bridge: handle ${handle} not found in table`,
        );
      }
      return v;
    },
    tryGet(handle: number): T | undefined {
      const v = safeGet(slots, handle);
      return v === null || v === undefined ? undefined : v;
    },
    remove(handle: number): T | null {
      const v = safeGet(slots, handle);
      if (v === null || v === undefined) return null;
      slots[handle] = null;
      free.push(handle);
      liveCount--;
      if (onEvict) onEvict(handle, v);
      return v;
    },
    has(handle: number): boolean {
      const v = safeGet(slots, handle);
      return v !== null && v !== undefined;
    },
    get size() {
      return liveCount;
    },
    *entries(): IterableIterator<[number, T]> {
      for (let i = 1; i < slots.length; i++) {
        const v = slots[i];
        if (v !== null && v !== undefined) yield [i, v as T];
      }
    },
    clear(): void {
      if (onEvict) {
        for (let i = 1; i < slots.length; i++) {
          const v = slots[i];
          if (v !== null && v !== undefined) {
            slots[i] = null;
            onEvict(i, v as T);
          }
        }
      }
      slots.length = 1; // keep the sentinel
      free.length = 0;
      liveCount = 0;
    },
  };
}

function safeGet<T>(slots: Array<T | null>, handle: number): T | null | undefined {
  // Guard against negatives, NaN, non-integer, and the sentinel slot.
  if (!Number.isInteger(handle) || handle <= 0 || handle >= slots.length) {
    return undefined;
  }
  return slots[handle];
}
