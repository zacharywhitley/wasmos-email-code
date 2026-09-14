// Node smoke for the `instrumentCore` + `instantiateCore` embedder
// hooks introduced on `bootRuntimeGuest`. Sibling of `node-smoke.mjs`
// — same style, minimal, no test framework.
//
// What this exercises: booting with counter-only stub hooks then
// asking the runtime-guest to parse + instantiate a real component.
// The runtime-guest calls `hostCompile` (per inner core module) and
// `hostInstantiate` / `hostInstantiateWithImports` (per instance) via
// its transport lane; those call sites now route through the two
// hooks when the loader has wired them.
//
// Green = both counters > 0 = the hook seam is live end-to-end.
// Regression = either counter stays at zero, meaning transport-impl
// bypassed the hook on some path.
//
// Run:
//
//   node src/node-smoke-hooks.mjs
//
// Uses `runtime-guest/form-recovery.wasm` as the workload component
// since it is already checked in as the demo fixture; if that file is
// missing (someone stripped it), the smoke skips with a clear message.

import { readFile } from 'node:fs/promises'
import { existsSync } from 'node:fs'
import {
  bootRuntimeGuest,
  detectWasmShape,
} from './wasmcm-runtime-guest-loader.mjs'

const runtimeGuestUrl = new URL(
  '../runtime-guest/wasmcm_runtime_guest.wasm',
  import.meta.url,
)
const componentUrl = new URL(
  '../runtime-guest/form-recovery.wasm',
  import.meta.url,
)

if (!existsSync(componentUrl)) {
  console.log(
    `SKIP  ${componentUrl.pathname} not present — run ` +
      `\`npm run prep-component:form-recovery\` first.`,
  )
  process.exit(0)
}

const runtimeGuestBytes = new Uint8Array(await readFile(runtimeGuestUrl))
const componentBytes = new Uint8Array(await readFile(componentUrl))

// Sanity — make sure the workload really is a component.
const shape = detectWasmShape(componentBytes)
if (shape !== 'component') {
  console.error(`FAIL  component fixture has shape=${shape}, expected "component"`)
  process.exit(1)
}
console.log(`OK    fixtures loaded (runtime-guest ${runtimeGuestBytes.length} B, component ${componentBytes.length} B)`)

// Counter-only hooks. We intentionally do NOT rewrite bytes or add
// imports — the point of this smoke is to verify the seam fires, not
// to exercise wasm-opt. Real integrators plug in their transform + a
// JSPI Suspending `env.log_execution` on top of this seam.
let instrumentCalls = 0
let instantiateCalls = 0

const instrumentCore = (bytes) => {
  instrumentCalls++
  return bytes
}
const instantiateCore = (module, imports) => {
  instantiateCalls++
  return new WebAssembly.Instance(module, imports)
}

const boot = await bootRuntimeGuest(runtimeGuestBytes, {
  instrumentCore,
  instantiateCore,
})
console.log('OK    runtime-guest booted with hooks wired')

// Parse + instantiate. If the component declares imports the runtime-
// guest's imports-frame builder cannot satisfy from an empty binding
// list, this will throw — that's fine, we still expect the hooks to
// have fired for the inner core modules the parser touched before the
// error. Wrap in try/finally so we always report counts.
let workloadOk = false
try {
  const ch = boot.driver.parseComponent(componentBytes)
  const ih = boot.driver.instantiateWithImports(ch, [])
  console.log(`OK    component parsed + instantiated (componentHandle=${ch}, instanceHandle=${ih})`)
  workloadOk = true
} catch (e) {
  console.log(`INFO  component-level instantiate rejected: ${e && e.message ? e.message : e}`)
  console.log('      This is expected for a workload that declares host imports the')
  console.log('      smoke did not register; hooks are counted below regardless.')
}

console.log(`\nCounts:`)
console.log(`  instrumentCore fired: ${instrumentCalls}`)
console.log(`  instantiateCore fired: ${instantiateCalls}`)

let ok = true
if (instrumentCalls === 0) {
  console.error('FAIL  instrumentCore never fired — transport-impl bypassed the compile hook')
  ok = false
}
if (instantiateCalls === 0) {
  console.error('FAIL  instantiateCore never fired — transport-impl bypassed the instantiate hook')
  ok = false
}

if (ok) {
  console.log(`\nOK    both embedder hooks fired end-to-end${workloadOk ? '' : ' (workload instantiate itself did not need to succeed for this)'}`)
} else {
  process.exit(1)
}
