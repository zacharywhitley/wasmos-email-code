// S13 #2 Slice 2+: the shared @tegmentum/wasmos-browser runtime-guest boot.
// Lazily fetches + compiles the ~1.7 MB wasmcm_runtime_guest.wasm interpreter
// once and hands the same booted driver to every consumer (runner.ts's Slice-1
// scenario, BrowserRuntime, ControlActor). JSPI is enabled ('auto') so the
// driver's Suspending wrapper is armed — girder's host.call / host.recv return
// Promises and must suspend the guest fiber.
import {
  bootRuntimeGuest,
  readRuntimeGuestBytes,
} from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'

export type RuntimeGuestBoot = Awaited<ReturnType<typeof bootRuntimeGuest>>

let runtimeGuestBootPromise: Promise<RuntimeGuestBoot> | null = null
// Cache the runtime-guest bytes after the first fetch so
// `bootFreshRuntimeGuest` can reuse them for per-loop-actor boots without
// a repeat network round-trip.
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

/**
 * Boot a FRESH runtime-guest instance for a loop-actor so its long-lived
 * JSPI stack (parked on `host.recv`, resumed to call `host.reply`) doesn't
 * share the runtime-guest wasm's shadow stack with an in-flight turn-
 * actor's dispatch on the shared runtime-guest. See
 * `memory/loop-recv-reply-shadow-stack.md` for the shadow-stack diagnosis.
 *
 * `bootRuntimeGuest` allocates a fresh transport instance per call by
 * default (as of wasmos-browser's per-boot-transport refactor), so each
 * returned boot has entirely private handle tables, guest-memory triple,
 * and dispatch-callback singletons — no snapshot/restore ceremony is
 * needed to keep the shared driver's state intact.
 */
export async function bootFreshRuntimeGuest(): Promise<RuntimeGuestBoot> {
  if (!cachedGuestBytes) {
    await getRuntimeGuest()
  }
  return bootRuntimeGuest(cachedGuestBytes!, { jspi: 'auto' })
}
