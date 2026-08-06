// Node-run sanity check for the browser loader port. Because the port
// only diverges from the Node embedder loader at the fetch/readFile
// boundary (and doesn't touch any DOM globals), a successful boot
// under Node here is strong evidence that the same code paths will
// work under a browser. Run:
//
//   node src/node-smoke.mjs
//
// A green run prints all expected exports + memory pages; a failure
// prints the specific missing export or link error.
//
// This is intentionally *not* wired into the vite dev server — that
// runs in the browser and is the primary verification target. This
// script exists purely so a Node-first developer can iterate on the
// loader without opening a browser.

import { readFile } from 'node:fs/promises'
import {
  bootRuntimeGuest,
  bootComponentGuest,
  detectWasmShape,
  isComponent,
  isCoreModule,
  jspiAvailable,
} from './wasmcm-runtime-guest-loader.mjs'

const bytes = new Uint8Array(await readFile(new URL('../runtime-guest/wasmcm_runtime_guest.wasm', import.meta.url)))
const boot = await bootRuntimeGuest(bytes)

const required = [
  'wasmcm_alloc',
  'wasmcm_free',
  'wasmcm_parse_v2',
  'wasmcm_register_host_provider',
  'wasmcm_instantiate_with_imports_v2',
  'wasmcm_call_export_v2',
  'cabi_realloc',
  'memory',
]
let ok = true
for (const name of required) {
  const kind = typeof boot.ex[name]
  const isMem = name === 'memory'
  const good = isMem ? boot.ex[name] instanceof WebAssembly.Memory : kind === 'function'
  console.log(`  ${good ? 'OK ' : 'MISS'} export ${name} (${kind})`)
  if (!good) ok = false
}
console.log(`\ninstance: ${boot.instance instanceof WebAssembly.Instance ? 'OK' : 'FAIL'}`)
console.log(`memory pages: ${boot.memory.buffer.byteLength / 65536}`)

// Sanity-check JSPI-mode boot when the runtime exposes JSPI (Chrome
// 137+, Node 26 default, Node 22 with --experimental-wasm-jspi). This
// pins the wall-25 JSPI-suspension chain (loader wraps
// dispatch-host-callback in `promising` + transport::host-call in
// `Suspending`) against silent regressions: any structural break in the
// wrappers surfaces here as a boot-time link/typing failure rather than
// only in downstream consumers.
if (jspiAvailable()) {
  const jspiBoot = await bootRuntimeGuest(bytes, { jspi: true })
  const jspiOk = required.every((name) => {
    const kind = typeof jspiBoot.ex[name]
    return name === 'memory'
      ? jspiBoot.ex[name] instanceof WebAssembly.Memory
      : kind === 'function'
  })
  console.log(`\njspi boot: ${jspiOk ? 'OK' : 'FAIL'} (jspi=${jspiBoot.driver.jspi})`)
  if (!jspiOk || jspiBoot.driver.jspi !== true) ok = false
} else {
  console.log('\njspi boot: skipped (runtime lacks WebAssembly.Suspending / promising)')
}

// ---------------------------------------------------------------
// Component-guest boot path (bootComponentGuest).
//
// The bundled `runtime-guest/form-recovery.wasm` is a real
// componentised guest — output of `cargo component build` on
// `wasm-continuity-example-form-recovery`. This block exercises the
// full path exposed by the new `bootComponentGuest` API:
//
//   1. Shape detection classifies the two fixtures correctly.
//   2. `bootComponentGuest` boots a fresh runtime-guest, parses the
//      component, instantiates.
//   3. A guest export (`read-title` — string return, no args) is
//      callable through the returned driver bundle.
//   4. A second component can be loaded by reusing the same runtime-
//      guest bundle (the `options.runtimeGuest` reuse path).
//
// Any regression at any of those points fails the smoke.
// ---------------------------------------------------------------

const componentBytes = new Uint8Array(
  await readFile(new URL('../runtime-guest/form-recovery.wasm', import.meta.url)),
)

console.log('\n---- component-guest boot ----')
console.log(`  ${detectWasmShape(bytes) === 'core-module' ? 'OK ' : 'MISS'} detectWasmShape(runtime-guest) === "core-module"`)
console.log(`  ${detectWasmShape(componentBytes) === 'component' ? 'OK ' : 'MISS'} detectWasmShape(form-recovery) === "component"`)
console.log(`  ${isCoreModule(bytes) && !isCoreModule(componentBytes) ? 'OK ' : 'MISS'} isCoreModule predicate`)
console.log(`  ${isComponent(componentBytes) && !isComponent(bytes) ? 'OK ' : 'MISS'} isComponent predicate`)
if (
  detectWasmShape(bytes) !== 'core-module'
  || detectWasmShape(componentBytes) !== 'component'
  || !isCoreModule(bytes) || isCoreModule(componentBytes)
  || !isComponent(componentBytes) || isComponent(bytes)
) ok = false

// bootRuntimeGuest guard: passing a component surfaces a diagnostic
// error rather than a generic WebAssembly.compile trap.
let sawBootRuntimeGuestRejection = false
try {
  await bootRuntimeGuest(componentBytes)
} catch (e) {
  sawBootRuntimeGuestRejection = /component/i.test(e.message)
    && /bootComponentGuest/i.test(e.message)
}
console.log(`  ${sawBootRuntimeGuestRejection ? 'OK ' : 'MISS'} bootRuntimeGuest rejects a component with a helpful pointer`)
if (!sawBootRuntimeGuestRejection) ok = false

// bootComponentGuest guard: passing a core module surfaces a diagnostic.
let sawBootComponentGuestRejection = false
try {
  await bootComponentGuest(bytes, { runtimeGuestBytes: bytes })
} catch (e) {
  sawBootComponentGuestRejection = /core-Wasm module/i.test(e.message)
    && /bootRuntimeGuest/i.test(e.message)
}
console.log(`  ${sawBootComponentGuestRejection ? 'OK ' : 'MISS'} bootComponentGuest rejects a core module with a helpful pointer`)
if (!sawBootComponentGuestRejection) ok = false

// Full one-shot boot — fresh runtime-guest + component.
const cboot = await bootComponentGuest(componentBytes, { runtimeGuestBytes: bytes })
const cbootShapeOk =
  cboot.driver && typeof cboot.driver.callExport === 'function'
  && typeof cboot.componentHandle === 'number' && cboot.componentHandle > 0
  && typeof cboot.instanceHandle === 'number' && cboot.instanceHandle > 0
  && cboot.component === componentBytes
console.log(`  ${cbootShapeOk ? 'OK ' : 'MISS'} bootComponentGuest returns { driver, componentHandle, instanceHandle, component }`)
if (!cbootShapeOk) ok = false

// Actually invoke a component export end-to-end. `read-title` has an
// empty argument list and returns a `string`; wasm-cm's value-frame
// codec always wraps it in a 4-byte length prefix + 4-byte value count.
// A non-empty result frame here means the whole pipeline (transport
// bindings, embedder-callbacks, parse, instantiate, call-export)
// survived at least one full round-trip.
let exportOk = false
try {
  const IFACE = 'wasm-continuity:form-recovery/form'
  const raw = await cboot.driver.callExport(
    cboot.instanceHandle,
    `${IFACE}#read-title`,
    new Uint8Array(0),
  )
  exportOk = raw instanceof Uint8Array && raw.length >= 8
} catch (e) {
  exportOk = false
  console.log(`     call-export error: ${e.message}`)
}
console.log(`  ${exportOk ? 'OK ' : 'MISS'} driver.callExport(instance, "form#read-title") returns a value frame`)
if (!exportOk) ok = false

// Reuse-a-booted-runtime-guest path.
const reboot = await bootRuntimeGuest(bytes)
const reuse = await bootComponentGuest(componentBytes, { runtimeGuest: reboot })
const reuseOk = reuse.driver === reboot.driver
  && reuse.componentHandle > 0
  && reuse.instanceHandle > 0
console.log(`  ${reuseOk ? 'OK ' : 'MISS'} bootComponentGuest reuses an already-booted runtime-guest`)
if (!reuseOk) ok = false

if (!ok) process.exit(1)
