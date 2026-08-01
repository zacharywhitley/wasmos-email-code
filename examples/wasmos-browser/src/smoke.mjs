// Minimal browser smoke test for the wasmos-browser scaffold.
//
// Fetches wasmcm_runtime_guest.wasm from the same origin, boots it
// via the browser loader, and asserts the raw C-ABI exports the
// driver depends on are all present. No component is instantiated —
// this is purely the boot handshake proof.
//
// A demo that goes further (register a host provider, parse a
// component, invoke an export) lives elsewhere; the wasmbrowsers /
// examples/form-recovery/ demo is the intended primary consumer.

import { bootRuntimeGuestFromUrl } from './wasmcm-runtime-guest-loader.mjs'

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
    const url = new URL('/wasmcm_runtime_guest.wasm', location.href).toString()
    setStatus('Fetching runtime-guest…')
    log(`fetch ${url}`)

    const t0 = performance.now()
    const boot = await bootRuntimeGuestFromUrl(url)
    const t1 = performance.now()
    log(`booted in ${(t1 - t0).toFixed(0)}ms`)

    const ex = boot.ex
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
    for (const name of required) {
      const kind = typeof ex[name]
      const ok = name === 'memory' ? ex[name] instanceof WebAssembly.Memory : kind === 'function'
      log(`  ${ok ? 'OK ' : 'MISS'} export ${name} (${kind})`)
      if (!ok) throw new Error(`runtime-guest missing export ${name}`)
    }

    log(`\ninstance: ${boot.instance instanceof WebAssembly.Instance ? 'OK' : 'FAIL'}`)
    log(`memory pages: ${boot.memory.buffer.byteLength / 65536}`)

    setStatus('OK — runtime-guest booted, all required exports present', 'ok')
  } catch (e) {
    const err = e
    setStatus(`Boot failed: ${err.message}`, 'err')
    log(`\n${err.name}: ${err.message}`)
    if (err.stack) log(err.stack)
  }
}

void main()
