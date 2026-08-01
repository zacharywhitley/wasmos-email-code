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
import { bootRuntimeGuest, jspiAvailable } from './wasmcm-runtime-guest-loader.mjs'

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

if (!ok) process.exit(1)
