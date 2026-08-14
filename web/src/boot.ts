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

export function getRuntimeGuest(): Promise<RuntimeGuestBoot> {
  if (runtimeGuestBootPromise) return runtimeGuestBootPromise
  runtimeGuestBootPromise = (async () => {
    const bytes = await readRuntimeGuestBytes(runtimeGuestUrl)
    return bootRuntimeGuest(bytes, { jspi: 'auto' })
  })()
  return runtimeGuestBootPromise
}
