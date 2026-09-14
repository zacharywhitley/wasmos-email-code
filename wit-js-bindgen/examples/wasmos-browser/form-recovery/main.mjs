// form-recovery — browser tab that survives close, powered by the
// wasmos-browser scaffold.
//
// # What this demo does
//
// The page renders a form (title, body, priority radio, cursor
// indicator, dirty dot). Every user edit produces a fresh envelope
// stored in `localStorage` under a fixed key. Closing the tab and
// reopening restores every field, including the cursor position and
// the "unsaved changes" dirty flag.
//
// # Backed by a real wasm-continuity component
//
// This file used to keep a shadow `Form` in plain JavaScript and
// persist a hand-rolled JSON+base64 mirror to `localStorage`. That was
// a scaffolding shortcut; the shortcut is gone. The workload now runs
// as an actual `cargo component build`-produced Wasm component
// (`wasm-continuity-example-form-recovery`, sibling crate — see
// `wit/form-recovery.wit` for the interface) executed by the wasmcm
// runtime-guest that boots on page load. Every edit calls
// `driver.callExport(instance, "wasm-continuity:form-recovery/form#…")`;
// the envelope in localStorage is the same JSON-encoded
// `ContinuityEnvelope` `wasm-continuity-example-durable-continuation::EnvelopeSink`
// writes to disk on the native lane.
//
// # Run
//
//   npm install && npm run dev
//   → open http://localhost:5175/form-recovery/
//
// The component's `.wasm` file is expected under
// `runtime-guest/form-recovery.wasm` (Vite's publicDir). To regenerate
// after a workload change, from the wasm-continuity repo root:
//
//   cargo component build --release -p wasm-continuity-example-form-recovery
//   cp target/wasm32-unknown-unknown/release/wasm_continuity_example_form_recovery.wasm \
//      /path/to/wit-js-bindgen/examples/wasmos-browser/runtime-guest/form-recovery.wasm
//
// or run this demo's `npm run prep-component` (see package.json).

// Consume the scaffold via the package's public surface — the same
// two-line contract any downstream repo would use after
// `npm install @tegmentum/wasmos-browser`. Self-referencing works here
// because the demo lives inside the scaffold package (which declares
// `@tegmentum/wasmos-browser` as its own name in package.json), and
// Vite's `?url` transform emits the runtime-guest .wasm as a hashed
// static asset resolved through the package's exports map.
import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'

// ---------------------------------------------------------------
// Constants
// ---------------------------------------------------------------

const STORAGE_KEY = 'wasm-continuity-form-recovery-envelope'
const SAVE_DEBOUNCE_MS = 250
const IFACE = 'wasm-continuity:form-recovery/form'

// The form-recovery component still ships alongside the runtime-guest
// in the scaffold's Vite publicDir — consumers who copy this demo into
// their own repo would swap this for their own component URL.
const COMPONENT_URL = '/form-recovery.wasm'

// ---------------------------------------------------------------
// WasmCM value-frame codec (subset).
//
// `driver.callExport` speaks the runtime-guest's own tagged wire —
// `[u32 total_bytes | u32 count | encoded_value * count]` per value —
// NOT the WIT canonical ABI. Byte-for-byte mirror of
// `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`; only the
// arms this demo actually round-trips are implemented. If a future
// export needs record / variant / etc., copy the additional arms from
// `~/git/wasmos/tests/fixtures/e2e-node-to-wasmtime/src/codec.mjs`.
// ---------------------------------------------------------------

const TAG_BOOL = 0
const TAG_U8 = 2
const TAG_U32 = 6
const TAG_STRING = 12
const TAG_LIST = 13
const TAG_RESULT = 18
const TAG_ENUM = 20

const utf8Encoder = new TextEncoder()
const utf8Decoder = new TextDecoder('utf-8', { fatal: true })

function encodeFrame(values) {
  if (values.length === 0) return new Uint8Array(0)
  const chunks = []
  let length = 4 // total_bytes placeholder
  const count = new Uint8Array(4)
  new DataView(count.buffer).setUint32(0, values.length, true)
  chunks.push(count)
  length += 4
  for (const v of values) length += encodeValue(chunks, v)
  const buf = new Uint8Array(length)
  new DataView(buf.buffer).setUint32(0, length, true)
  let off = 4
  for (const c of chunks) {
    buf.set(c, off)
    off += c.byteLength
  }
  return buf
}

function encodeValue(chunks, v) {
  switch (v.tag) {
    case 'string': {
      const bytes = utf8Encoder.encode(v.val)
      const buf = new Uint8Array(4 + 4 + bytes.byteLength)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, TAG_STRING, true)
      dv.setUint32(4, bytes.byteLength, true)
      buf.set(bytes, 8)
      chunks.push(buf)
      return buf.byteLength
    }
    case 'u32': {
      const buf = new Uint8Array(8)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, TAG_U32, true)
      dv.setUint32(4, v.val >>> 0, true)
      chunks.push(buf)
      return 8
    }
    case 'enum': {
      // { case: 'high', caseIndex: 2 }
      const nameBytes = utf8Encoder.encode(v.case)
      const buf = new Uint8Array(4 + 4 + 4 + nameBytes.byteLength)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, TAG_ENUM, true)
      dv.setUint32(4, v.caseIndex >>> 0, true)
      dv.setUint32(8, nameBytes.byteLength, true)
      buf.set(nameBytes, 12)
      chunks.push(buf)
      return buf.byteLength
    }
    case 'bytes-as-list': {
      // list<u8> encoded as [TAG_LIST | count | (TAG_U8 | u8) * count]
      const src = v.val
      const buf = new Uint8Array(4 + 4 + src.length * 5)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, TAG_LIST, true)
      dv.setUint32(4, src.length, true)
      let o = 8
      for (const b of src) {
        dv.setUint32(o, TAG_U8, true)
        buf[o + 4] = b & 0xff
        o += 5
      }
      chunks.push(buf)
      return buf.byteLength
    }
    default:
      throw new Error(`encodeValue: unsupported tag ${v.tag}`)
  }
}

function decodeFrame(bytes) {
  if (bytes.byteLength === 0) return []
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  let pos = 4 // skip total_bytes header
  const count = dv.getUint32(pos, true)
  pos += 4
  const out = []
  for (let i = 0; i < count; i++) {
    const { value, next } = decodeValue(bytes, dv, pos)
    out.push(value)
    pos = next
  }
  return out
}

function decodeValue(bytes, dv, pos) {
  const tag = dv.getUint32(pos, true)
  pos += 4
  switch (tag) {
    case TAG_BOOL:
      return { value: { tag: 'bool', val: bytes[pos] === 1 }, next: pos + 1 }
    case TAG_U32: {
      const val = dv.getUint32(pos, true)
      return { value: { tag: 'u32', val }, next: pos + 4 }
    }
    case TAG_STRING: {
      const len = dv.getUint32(pos, true)
      pos += 4
      const val = len === 0 ? '' : utf8Decoder.decode(bytes.subarray(pos, pos + len))
      return { value: { tag: 'string', val }, next: pos + len }
    }
    case TAG_ENUM: {
      const caseIndex = dv.getUint32(pos, true)
      pos += 4
      const nameLen = dv.getUint32(pos, true)
      pos += 4
      const caseName = utf8Decoder.decode(bytes.subarray(pos, pos + nameLen))
      return {
        value: { tag: 'enum', case: caseName, caseIndex },
        next: pos + nameLen,
      }
    }
    case TAG_LIST: {
      const count = dv.getUint32(pos, true)
      pos += 4
      const items = new Uint8Array(count)
      // Fast path: guest returns `list<u8>` for `snapshot` and every
      // list element is `[TAG_U8 | u8]` = 5 bytes. We collapse it to
      // a plain Uint8Array on the way out.
      for (let i = 0; i < count; i++) {
        const elemTag = dv.getUint32(pos, true)
        pos += 4
        if (elemTag !== TAG_U8) {
          throw new Error(`decodeValue: list expected TAG_U8 elements, got tag ${elemTag}`)
        }
        items[i] = bytes[pos]
        pos += 1
      }
      return { value: { tag: 'bytes', val: items }, next: pos }
    }
    case TAG_RESULT: {
      const isOk = bytes[pos] === 1
      pos += 1
      const hasPayload = bytes[pos] === 1
      pos += 1
      let payload
      if (hasPayload) {
        const inner = decodeValue(bytes, dv, pos)
        payload = inner.value
        pos = inner.next
      }
      return { value: { tag: 'result', ok: isOk, payload }, next: pos }
    }
    default:
      throw new Error(`decodeValue: unsupported tag ${tag} at pos ${pos - 4}`)
  }
}

// ---------------------------------------------------------------
// Envelope <-> localStorage.
//
// The wire is the raw envelope bytes the component returns — JSON on
// the way in, base64 on the way to localStorage so the string is
// storage-safe. On hydrate we reverse the encoding and hand the raw
// bytes back to the component's `hydrate` export.
// ---------------------------------------------------------------

function bytesToBase64(bytes) {
  let bin = ''
  for (const b of bytes) bin += String.fromCharCode(b)
  return btoa(bin)
}

function base64ToBytes(str) {
  const bin = atob(str)
  const bytes = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
  return bytes
}

// ---------------------------------------------------------------
// UI wiring.
// ---------------------------------------------------------------

const $ = (id) => document.getElementById(id)
const titleEl = $('title')
const bodyEl = $('body')
const dirtyDot = $('dirtyDot')
const cursorEl = $('cursor')
const envSizeEl = $('envSize')
const saveCountEl = $('saveCount')
const rgStatusEl = $('rgStatus')
const statusEl = $('status')

let saveCount = 0
let pendingTimer = null
// Single-in-flight lock: chained keystrokes each queue a debounced
// save, but only one call sequence walks the component at a time so a
// slow snapshot never overlaps with the next.
let saving = false
let deferredSave = false

let boot = null
let instanceHandle = 0

// Priority radio: WIT enum case indices match Rust `Priority`
// (low = 0, normal = 1, high = 2). Kept in one place so a WIT reorder
// only edits this table.
const PRIORITIES = ['low', 'normal', 'high']
function priorityEnum(name) {
  const caseIndex = PRIORITIES.indexOf(name)
  if (caseIndex < 0) throw new Error(`bad priority ${name}`)
  return { tag: 'enum', case: name, caseIndex }
}

function callExport(fn, argValues) {
  const argFrame = encodeFrame(argValues)
  const raw = boot.driver.callExport(instanceHandle, `${IFACE}#${fn}`, argFrame)
  return decodeFrame(raw)
}

function callReturningString(fn) {
  const out = callExport(fn, [])
  if (out.length !== 1 || out[0].tag !== 'string') {
    throw new Error(`${fn}: expected string, got ${JSON.stringify(out)}`)
  }
  return out[0].val
}

function callReturningU32(fn) {
  const out = callExport(fn, [])
  if (out.length !== 1 || out[0].tag !== 'u32') {
    throw new Error(`${fn}: expected u32, got ${JSON.stringify(out)}`)
  }
  return out[0].val
}

function callReturningBool(fn) {
  const out = callExport(fn, [])
  if (out.length !== 1 || out[0].tag !== 'bool') {
    throw new Error(`${fn}: expected bool, got ${JSON.stringify(out)}`)
  }
  return out[0].val
}

function callReturningEnum(fn) {
  const out = callExport(fn, [])
  if (out.length !== 1 || out[0].tag !== 'enum') {
    throw new Error(`${fn}: expected enum, got ${JSON.stringify(out)}`)
  }
  return out[0].case
}

function snapshotEnvelope() {
  const out = callExport('snapshot', [])
  if (out.length !== 1 || out[0].tag !== 'bytes') {
    throw new Error(`snapshot: expected bytes, got ${JSON.stringify(out)}`)
  }
  return out[0].val
}

function hydrateEnvelope(bytes) {
  const out = callExport('hydrate', [{ tag: 'bytes-as-list', val: bytes }])
  if (out.length !== 1 || out[0].tag !== 'result') {
    throw new Error(`hydrate: expected result, got ${JSON.stringify(out)}`)
  }
  const r = out[0]
  if (!r.ok) {
    const msg = r.payload?.tag === 'string' ? r.payload.val : JSON.stringify(r.payload)
    throw new Error(`hydrate rejected: ${msg}`)
  }
}

function refreshUI() {
  const title = callReturningString('read-title')
  const body = callReturningString('read-body')
  const priority = callReturningEnum('read-priority')
  const cursor = callReturningU32('read-cursor')
  const dirty = callReturningBool('read-dirty')

  titleEl.value = title
  bodyEl.value = body
  for (const el of document.querySelectorAll('input[name="priority"]')) {
    el.checked = el.value === priority
  }
  dirtyDot.classList.toggle('dirty', dirty)
  cursorEl.textContent = String(cursor)
  if (document.activeElement === bodyEl) {
    bodyEl.setSelectionRange(cursor, cursor)
  }
}

function setStatus(msg, kind = '') {
  statusEl.textContent = msg
  statusEl.className = kind
}

function scheduleSave() {
  if (pendingTimer !== null) clearTimeout(pendingTimer)
  pendingTimer = setTimeout(commitSave, SAVE_DEBOUNCE_MS)
}

function commitSave() {
  pendingTimer = null
  if (saving) {
    deferredSave = true
    return
  }
  saving = true
  try {
    const envelope = snapshotEnvelope()
    const encoded = bytesToBase64(envelope)
    localStorage.setItem(STORAGE_KEY, encoded)
    saveCount++
    envSizeEl.textContent = String(envelope.length)
    saveCountEl.textContent = String(saveCount)
    setStatus(
      `saved envelope (${envelope.length} B) — close the tab and reopen to test recovery`,
      'ok',
    )
  } catch (e) {
    setStatus(`save failed: ${e.message}`, 'err')
    console.error('form-recovery save failed:', e)
  } finally {
    saving = false
    if (deferredSave) {
      deferredSave = false
      scheduleSave()
    }
  }
}

// ---------------------------------------------------------------
// Event wiring — each edit lifts through the component; the component
// is the source of truth, the DOM is a view.
// ---------------------------------------------------------------

titleEl.addEventListener('input', () => {
  try {
    callExport('set-title', [{ tag: 'string', val: titleEl.value }])
    refreshUI()
    scheduleSave()
  } catch (e) {
    setStatus(`set-title failed: ${e.message}`, 'err')
    console.error(e)
  }
})

bodyEl.addEventListener('input', () => {
  try {
    callExport('set-body', [{ tag: 'string', val: bodyEl.value }])
    // Cursor rides with body edits: the substrate's body-shrink clamp
    // is the component's job (see set_body in src/lib.rs), but the
    // freshly-typed caret position is a signal only the DOM knows.
    callExport('set-cursor', [{ tag: 'u32', val: bodyEl.selectionStart ?? 0 }])
    refreshUI()
    scheduleSave()
  } catch (e) {
    setStatus(`set-body failed: ${e.message}`, 'err')
    console.error(e)
  }
})

bodyEl.addEventListener('click', () => {
  try {
    callExport('set-cursor', [{ tag: 'u32', val: bodyEl.selectionStart ?? 0 }])
    refreshUI()
    scheduleSave()
  } catch (e) {
    console.error(e)
  }
})
bodyEl.addEventListener('keyup', () => {
  try {
    callExport('set-cursor', [{ tag: 'u32', val: bodyEl.selectionStart ?? 0 }])
    refreshUI()
    scheduleSave()
  } catch (e) {
    console.error(e)
  }
})

for (const el of document.querySelectorAll('input[name="priority"]')) {
  el.addEventListener('change', () => {
    try {
      callExport('set-priority', [priorityEnum(el.value)])
      refreshUI()
      scheduleSave()
    } catch (e) {
      setStatus(`set-priority failed: ${e.message}`, 'err')
      console.error(e)
    }
  })
}

// Final synchronous flush on tab close — pagehide is more reliable
// than beforeunload for this pattern (fires in bfcache case too).
window.addEventListener('pagehide', () => {
  if (pendingTimer !== null) {
    clearTimeout(pendingTimer)
    pendingTimer = null
  }
  if (instanceHandle) {
    try {
      const envelope = snapshotEnvelope()
      localStorage.setItem(STORAGE_KEY, bytesToBase64(envelope))
    } catch {
      /* localStorage can only fail on quota / private mode */
    }
  }
})

// ---------------------------------------------------------------
// Boot: fetch runtime-guest → boot → fetch component → parse →
// instantiate → hydrate localStorage (if any) → paint.
// ---------------------------------------------------------------

async function main() {
  setStatus('booting runtime-guest…', '')
  try {
    rgStatusEl.textContent = 'booting…'
    // `runtimeGuestUrl` came from the Vite `?url` import above — Vite
    // resolved it through the scaffold package's exports map and emitted
    // a hashed asset URL.
    boot = await bootRuntimeGuestFromUrl(runtimeGuestUrl)
    rgStatusEl.textContent = 'OK'
  } catch (e) {
    rgStatusEl.textContent = 'FAIL'
    rgStatusEl.title = e.message
    setStatus(`runtime-guest boot failed: ${e.message}`, 'err')
    console.error('runtime-guest boot failed:', e)
    return
  }

  let componentBytes
  try {
    setStatus('fetching component…', '')
    const url = new URL(COMPONENT_URL, location.href).toString()
    const res = await fetch(url)
    if (!res.ok) throw new Error(`HTTP ${res.status} ${res.statusText}`)
    componentBytes = new Uint8Array(await res.arrayBuffer())
  } catch (e) {
    setStatus(`component fetch failed: ${e.message}`, 'err')
    console.error(e)
    return
  }

  let componentHandle
  try {
    // `driver.parseComponent` auto-falls back to cabi_realloc when the
    // component exceeds the runtime-guest's 64 KiB dispatch-scratch cap
    // (see the loader's parseComponent JSDoc). Every real
    // cargo-component-produced workload — including this one (~430 KB)
    // — trips the cap; the driver handles it invisibly.
    componentHandle = boot.driver.parseComponent(componentBytes)
  } catch (e) {
    setStatus(`parseComponent failed: ${e.message}`, 'err')
    console.error(e)
    return
  }

  try {
    // Component takes no host imports — every dependency is in-guest
    // (postcard + serde_json + blake3 + uuid). Empty imports slot fits.
    instanceHandle = boot.driver.instantiateWithImports(componentHandle, [])
  } catch (e) {
    setStatus(`instantiateWithImports failed: ${e.message}`, 'err')
    console.error(e)
    return
  }

  // Hydrate from localStorage if a prior envelope survives.
  const raw = localStorage.getItem(STORAGE_KEY)
  if (raw !== null) {
    try {
      const bytes = base64ToBytes(raw)
      hydrateEnvelope(bytes)
      const dirty = callReturningBool('read-dirty')
      const cursor = callReturningU32('read-cursor')
      setStatus(
        `hydrated from localStorage (${bytes.length} B, dirty=${dirty}, cursor=${cursor}) — edit to persist a new envelope`,
        'ok',
      )
    } catch (e) {
      console.warn(`form-recovery: hydrate failed (${e.message}) — starting fresh`)
      localStorage.removeItem(STORAGE_KEY)
      setStatus(
        `corrupt localStorage envelope discarded (${e.message}) — starting fresh`,
        'err',
      )
    }
  } else {
    setStatus('empty localStorage — type into the form to persist an envelope', '')
  }

  refreshUI()
}

void main()
