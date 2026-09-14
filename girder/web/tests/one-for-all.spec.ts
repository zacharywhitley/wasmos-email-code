import { test, expect, type Page } from '@playwright/test'

async function girderResult(page: Page, name: string) {
  await page.goto('/')
  await page.waitForFunction(
    (n) => ((window as unknown as { girderResults?: Record<string, unknown> }).girderResults ?? {})[n] !== undefined,
    name,
    { timeout: 30000 }
  )
  return page.evaluate(
    (n) =>
      (
        window as unknown as {
          girderResults: Record<string, { ok: boolean; error?: string } & Record<string, unknown>>
        }
      ).girderResults[n],
    name
  )
}

// S13 #2 gate `c13_control_one_for_all` (increment 9): the control plane DRIVES
// mechanism. The wasm control-actor holds the group {a,b,c}; crashing only `a`
// makes it call ctl.restart on the healthy siblings b,c, which the runtime
// carries out — so one crash restarts all three. The browser analogue of S12
// c12_one_for_all_restarts_siblings: supervision *topology* lives in the wasm
// policy while the runtime stays flat one-for-one.
test('c13_control_one_for_all: the control-actor drives a one-for-all restart', async ({ page }) => {
  const result = await girderResult(page, 'control_one_for_all')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  // a restarts on its own trap; b and c are restarted by the driven fan-out
  // (control-plane-killed, not failures) — provable only if the wasm drove the host.
  expect(result.events).toEqual([
    { actor: 'a', event: 'restarted', failure: 'trap', restarts: 1 },
    { actor: 'b', event: 'restarted', failure: 'supervisor-killed', restarts: 1 },
    { actor: 'c', event: 'restarted', failure: 'supervisor-killed', restarts: 1 },
  ])
})
