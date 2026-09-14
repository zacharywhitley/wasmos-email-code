// Wall 28e diagnostic — dump the wasm-cm runtime-guest trace ring
// after loop_recv_reply fails, print a decoded event stream so a
// human can identify which mutation on which fiber's state corrupts
// what a peer observes.
//
// Sets up: enable diag → run loop_recv_reply scenario → read ring
// via wasmcm_diag_dump. Not a normal gate; run manually while
// hunting the trap.
import { test } from '@playwright/test'

// Isolate the diagnostic to just loop_recv_reply — the harness runs
// all scenarios in sequence, so the trace ring fills up with actor_turn
// / host_import / etc. before loop_recv_reply runs. We poll for
// loop_recv_reply's result to appear, then CLEAR the ring, then
// re-run the scenario in isolation by fetching runner state directly.
//
// Alternative: mutate runner.ts to only run loop_recv_reply. Simpler.
test('diag loop_recv_reply', async ({ page }) => {
  test.setTimeout(60000)
  page.on('pageerror', (err) => console.log(`[PAGE ERROR]`, err.message))
  page.on('console', (msg) => {
    const t = msg.text()
    if (
      t.startsWith('[diag]') ||
      t.startsWith('[28c') ||
      t.startsWith('[jsdiag]') ||
      t.startsWith('[PAGE ERROR]')
    ) {
      console.log(t)
    }
  })
  // Enable on-wire dump BEFORE the page loads so it fires on the very
  // first scenario. Scenarios auto-run at page load.
  await page.addInitScript(() => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    ;(window as any).__wasmcmDiagOnWire = true
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    ;(window as any).WASMOS_BROWSER_DEBUG = true
  })
  // Capture ALL browser console (not just diag prefixes) so we see the
  // JS trap stack that transport-impl.mjs's `hostCall` wraps into
  // HOST_ERR_TRAP.
  page.on('console', (msg) => {
    const t = msg.text()
    if (t.includes('DECODED') || t.includes('PROMISE REJECTED')) {
      console.log('[browser]', t.slice(0, 800))
    }
  })
  await page.goto('/')
  await page.waitForFunction(
    () => (window as unknown as { girderResults?: Record<string, unknown> }).girderResults?.['actor_turn'] !== undefined,
    { timeout: 30000 }
  )
  // The runtime-guest's diag API lives on `boot.ex` — the singleton
  // driver is stashed on window by the harness for tests to reach.
  // Enable, wait for loop_recv_reply to run, dump.
  const dump = await page.evaluate(async () => {
    interface DiagWindow {
      __girderBootExports?: {
        wasmcm_diag_enable?: () => void
        wasmcm_diag_clear?: () => void
        wasmcm_diag_dump?: (ptr: number, cap: number) => number
        wasmcm_alloc?: (size: number, align: number) => number
        wasmcm_free?: (ptr: number, size: number) => void
        memory?: WebAssembly.Memory
      }
      girderResults?: Record<string, unknown>
    }
    const w = window as unknown as DiagWindow
    const ex = w.__girderBootExports
    if (!ex?.wasmcm_diag_dump) {
      return { error: 'diag exports not attached to window.__girderBootExports' }
    }
    // Enable diag NOW; the loop_recv_reply scenario will run in
    // sequence and populate the ring. If it already ran before we
    // got here, we still capture its final state.
    ex.wasmcm_diag_enable?.()
    // Wait for loop_recv_reply to finish (pass or fail).
    const deadline = Date.now() + 30000
    while (Date.now() < deadline) {
      if (w.girderResults?.['loop_recv_reply'] !== undefined) break
      await new Promise((r) => setTimeout(r, 100))
    }
    // Read ring: 2048 entries × 32 bytes = 65536 bytes.
    const CAP = 65536
    const ENTRY_SZ = 32
    const ptr = ex.wasmcm_alloc!(CAP, 8)
    if (ptr === 0) return { error: 'alloc failed' }
    try {
      const nonzero = ex.wasmcm_diag_dump(ptr, CAP)
      const dv = new DataView(ex.memory!.buffer, ptr, CAP)
      const out: Array<Record<string, unknown>> = []
      for (let i = 0; i < 2048; i++) {
        const seq = dv.getBigUint64(i * ENTRY_SZ, true)
        if (seq === 0n) continue
        out.push({
          seq: seq.toString(),
          op: dv.getUint32(i * ENTRY_SZ + 8, true),
          fiber: dv.getUint32(i * ENTRY_SZ + 12, true),
          data0: dv.getBigUint64(i * ENTRY_SZ + 16, true).toString(16),
          data1: dv.getBigUint64(i * ENTRY_SZ + 24, true).toString(16),
        })
      }
      return { nonzero, entries: out, result: w.girderResults?.['loop_recv_reply'] }
    } finally {
      ex.wasmcm_free!(ptr, CAP)
    }
  })
  console.log('[diag] result:', JSON.stringify((dump as { result?: unknown }).result))
  console.log('[diag] nonzero:', (dump as { nonzero?: number }).nonzero)
  console.log('[diag] entries:')
  const OP_NAMES: Record<number, string> = {
    1: 'CALL_EXPORT_ENTER',
    2: 'CALL_EXPORT_EXIT_OK',
    3: 'CALL_EXPORT_EXIT_ERR',
    10: 'WIT_INSTANTIATE_ENTER',
    11: 'WIT_INSTANTIATE_EXIT',
    20: 'WIT_CALL_EXPORT_ENTER',
    21: 'WIT_CALL_EXPORT_EXIT',
    30: 'HOST_CALLBACK_ENTER',
    31: 'HOST_CALLBACK_EXIT',
    40: 'RAW_PTR_CAPTURE',
    50: 'INSTANCES_PUSH',
    51: 'INSTANCES_PUSHED',
    52: 'COMPONENTS_PUSH',
    53: 'COMPONENTS_PUSHED',
    54: 'HOST_PROVIDERS_PUSH',
    55: 'HOST_PROVIDERS_PUSHED',
    100: 'REALLOC_CALL',
    101: 'REALLOC_RETURN',
    102: 'REALLOC_ERR',
    110: 'TARGET_CALL_ENTER',
    111: 'TARGET_CALL_EXIT_OK',
    112: 'TARGET_CALL_EXIT_ERR',
    113: 'HOST_ARG',
    114: 'REALLOC_PEEK',
    115: 'REALLOC_PEEK_HIGH',
    60: 'SCRATCH_SET',
    61: 'HCDW_SAVE',
    62: 'HCDW_RESTORE',
    70: 'SCRATCH_ENTER',
    71: 'SCRATCH_EXIT',
  }
  const entries = (dump as { entries?: Array<Record<string, unknown>> }).entries ?? []
  for (const e of entries) {
    const opName = OP_NAMES[e.op as number] ?? `?${e.op}`
    console.log(
      `  seq=${e.seq} fiber=${e.fiber} op=${opName} data0=${e.data0} data1=${e.data1}`
    )
  }
})
