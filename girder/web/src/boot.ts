// S13 #2 Slice 2+: the shared @tegmentum/wasmos-browser runtime-guest boot.
// Lazily fetches + compiles the ~1.7 MB wasmcm_runtime_guest.wasm interpreter
// once and hands the same booted driver to every consumer (runner.ts's Slice-1
// scenario, BrowserRuntime, ControlActor). JSPI is enabled ('auto') so the
// driver's Suspending wrapper is armed — girder's host.call / host.recv return
// Promises and must suspend the guest fiber.
import {
  bootRuntimeGuest,
  readRuntimeGuestBytes,
  type BootRuntimeGuestOptions,
} from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'

export type RuntimeGuestBoot = Awaited<ReturnType<typeof bootRuntimeGuest>>

let runtimeGuestBootPromise: Promise<RuntimeGuestBoot> | null = null
// Cache the COMPILED WebAssembly.Module so per-loop-actor boots skip
// the expensive `WebAssembly.compile` step (~1s+ for the 1.7 MB blob)
// and pay only the instantiate cost (~ms). `bootRuntimeGuest` accepts
// either raw bytes or a Module, so we hand it the cached Module
// directly on subsequent boots.
let cachedGuestModule: WebAssembly.Module | null = null

export function getRuntimeGuest(): Promise<RuntimeGuestBoot> {
  if (runtimeGuestBootPromise) return runtimeGuestBootPromise
  runtimeGuestBootPromise = (async () => {
    const bytes = await readRuntimeGuestBytes(runtimeGuestUrl)
    const boot = await bootRuntimeGuest(bytes, { jspi: 'auto' })
    // Cache the compiled module surfaced on the boot bundle so
    // `bootFreshRuntimeGuest` reuses it — no repeat compile.
    cachedGuestModule = boot.module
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
 * and dispatch-callback singletons.
 *
 * Reuses the compiled `WebAssembly.Module` from the shared boot so a
 * fresh boot only pays the (~ms) instantiate cost rather than the
 * (~1 s) compile cost. Requires the shared boot to have run at least
 * once — we lazy-prime it if the caller reaches here first.
 *
 * Accepts extra `BootRuntimeGuestOptions` merged on top of the default
 * `{ jspi: 'auto' }` — auto-component scenarios pass their own
 * `instrumentCore` + `instantiateCore` hooks so they can swap in a
 * build-time-instrumented core and satisfy its `env.log_execution`
 * import.
 */
export async function bootFreshRuntimeGuest(
  extra: Omit<BootRuntimeGuestOptions, 'jspi'> = {}
): Promise<RuntimeGuestBoot> {
  if (!cachedGuestModule) {
    await getRuntimeGuest()
  }
  return bootRuntimeGuest(cachedGuestModule!, { jspi: 'auto', ...extra })
}

/**
 * The compiled runtime-guest `WebAssembly.Module`, primed via the shared boot
 * if not yet compiled. `WebAssembly.Module` is structured-cloneable, so this
 * is what Tier-W workers should receive over postMessage — a worker boot then
 * only pays the (~ms) instantiate cost, not the (~1 s) compile.
 */
export async function getRuntimeGuestModule(): Promise<WebAssembly.Module> {
  if (!cachedGuestModule) {
    await getRuntimeGuest()
  }
  return cachedGuestModule!
}
