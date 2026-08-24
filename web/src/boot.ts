// S13 #2 Slice 2+: the shared @tegmentum/wasmos-browser runtime-guest boot.
// Lazily fetches + compiles the ~1.7 MB wasmcm_runtime_guest.wasm interpreter
// once and hands the same booted driver to every consumer (runner.ts's Slice-1
// scenario, BrowserRuntime, ControlActor). JSPI is enabled ('auto') so the
// driver's Suspending wrapper is armed — girder's host.call / host.recv return
// Promises and must suspend the guest fiber.
import {
  bootRuntimeGuest,
  getDispatchHostCallback,
  getDispatchHostCallbackSuspending,
  getGuestState,
  readRuntimeGuestBytes,
  registerDispatchHostCallback,
  registerDispatchHostCallbackSuspending,
  setGuestMemory,
} from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'

export type RuntimeGuestBoot = Awaited<ReturnType<typeof bootRuntimeGuest>>

let runtimeGuestBootPromise: Promise<RuntimeGuestBoot> | null = null
// Cache the runtime-guest bytes after the first fetch so `bootFreshRuntimeGuest`
// can reuse them for secondary boots without a repeat network round-trip.
let cachedGuestBytes: Uint8Array | null = null

export function getRuntimeGuest(): Promise<RuntimeGuestBoot> {
  if (runtimeGuestBootPromise) return runtimeGuestBootPromise
  runtimeGuestBootPromise = (async () => {
    const bytes = await readRuntimeGuestBytes(runtimeGuestUrl)
    cachedGuestBytes = bytes as unknown as Uint8Array
    const boot = await bootRuntimeGuest(bytes, { jspi: 'auto' })
    // Wall 28e diag: enable the trace ring + expose exports so
    // `_diag_loop.spec.ts` can dump post-mortem. When diag exports
    // are absent (older wasm), skip cleanly.
    const ex = boot.ex as unknown as {
      wasmcm_diag_enable?: () => void
    }
    ex.wasmcm_diag_enable?.()
    ;(window as unknown as { __girderBootExports?: unknown }).__girderBootExports = boot.ex
    return boot
  })()
  return runtimeGuestBootPromise
}

/** Snapshot of the wasmos-browser transport module's singleton state. */
export interface TransportSnapshot {
  dispatch: ReturnType<typeof getDispatchHostCallback>
  dispatchSuspending: ReturnType<typeof getDispatchHostCallbackSuspending>
  guest: ReturnType<typeof getGuestState>
}

/**
 * Snapshot the wasmos-browser transport module's singleton state so an
 * embedder that boots a secondary runtime-guest can restore the shared
 * transport state to point back at the shared runtime-guest after the
 * secondary instance's setup + actor instantiation completes.
 */
export function snapshotTransportState(): TransportSnapshot {
  return {
    dispatch: getDispatchHostCallback(),
    dispatchSuspending: getDispatchHostCallbackSuspending(),
    guest: getGuestState(),
  }
}

/**
 * Restore a previous transport snapshot. Callables minted while the
 * secondary driver's state was active have already captured that state
 * at mint time (see wasmos-browser `createHostFuncCommon`); this restore
 * only affects subsequent mints and any code that reads the singletons.
 */
export function restoreTransportState(snap: TransportSnapshot): void {
  if (snap.dispatch) registerDispatchHostCallback(snap.dispatch)
  if (snap.dispatchSuspending) registerDispatchHostCallbackSuspending(snap.dispatchSuspending)
  if (snap.guest.memory && snap.guest.realloc) {
    setGuestMemory(snap.guest.memory, snap.guest.realloc, snap.guest.dispatchHostFunc)
  }
}

/**
 * Boot a FRESH runtime-guest instance so a long-lived JSPI stack (a
 * loop-actor parked on `host.recv`) doesn't share a shadow stack with
 * an in-flight turn-actor's dispatch on the shared runtime-guest. See
 * `memory/loop-recv-reply-shadow-stack.md` for the diagnosis.
 *
 * IMPORTANT: this only boots the runtime-guest — it does NOT restore the
 * shared transport state. The caller must bracket its actor setup with
 * `snapshotTransportState()` / `restoreTransportState()` so that the
 * fresh instance's mints (which happen DURING `parseComponent` /
 * `instantiateWithImports`, well after this function returns) capture
 * the fresh driver's transport state, and only AFTER the actor is fully
 * instantiated is the shared state restored.
 */
export async function bootFreshRuntimeGuest(): Promise<RuntimeGuestBoot> {
  if (!cachedGuestBytes) {
    await getRuntimeGuest()
  }
  const bytes = cachedGuestBytes!
  return bootRuntimeGuest(bytes, { jspi: 'auto' })
}
