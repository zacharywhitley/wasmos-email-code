// smoke-package/main.mjs — acceptance test for the published package.
//
// If this file boots the runtime-guest AND all four driver methods
// exist AND the wasm asset resolves via the package's export map,
// then any downstream repo that installs
// `@tegmentum/wasmos-browser` from npm can do the same. The exact
// two lines below are the ONLY interface a consumer needs to know:

import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'

const statusEl = document.getElementById('status')
const logEl = document.getElementById('log')

function log(msg) {
  logEl.textContent += msg + '\n'
  console.log(msg)
}
function setStatus(msg, kind = '') {
  statusEl.textContent = msg
  statusEl.className = kind
}

async function main() {
  try {
    log(`runtime-guest asset URL: ${runtimeGuestUrl}`)
    setStatus('Fetching runtime-guest…')

    const t0 = performance.now()
    const boot = await bootRuntimeGuestFromUrl(runtimeGuestUrl)
    const t1 = performance.now()
    log(`booted in ${(t1 - t0).toFixed(0)}ms`)

    // Runtime-guest raw exports — must be present or the driver is
    // useless.
    const rawExports = [
      'wasmcm_alloc',
      'wasmcm_free',
      'wasmcm_parse_v2',
      'wasmcm_register_host_provider',
      'wasmcm_instantiate_with_imports_v2',
      'wasmcm_call_export_v2',
      'cabi_realloc',
      'memory',
    ]
    for (const name of rawExports) {
      const kind = typeof boot.ex[name]
      const ok = name === 'memory'
        ? boot.ex[name] instanceof WebAssembly.Memory
        : kind === 'function'
      log(`  ${ok ? 'OK ' : 'MISS'} export ${name} (${kind})`)
      if (!ok) throw new Error(`runtime-guest missing export ${name}`)
    }

    // Driver facade — the public API surface consumers of this
    // package actually call.
    const driverMethods = [
      'registerHostProvider',
      'parseComponent',
      'instantiateWithImports',
      'callExport',
    ]
    for (const name of driverMethods) {
      const ok = typeof boot.driver[name] === 'function'
      log(`  ${ok ? 'OK ' : 'MISS'} driver.${name}`)
      if (!ok) throw new Error(`driver missing method ${name}`)
    }

    log(`\ninstance: ${boot.instance instanceof WebAssembly.Instance ? 'OK' : 'FAIL'}`)
    log(`memory pages: ${boot.memory.buffer.byteLength / 65536}`)

    setStatus('OK — package consumed successfully via export map', 'ok')
  } catch (e) {
    setStatus(`Boot failed: ${e.message}`, 'err')
    log(`\n${e.name}: ${e.message}`)
    if (e.stack) log(e.stack)
  }
}

void main()
