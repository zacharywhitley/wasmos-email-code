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

// S13 #2 gate `c13_control_actor_governs_supervision` (increment 5): the S12
// wasm control-actor, loaded over the polyfill, is the supervision policy. With
// its limit=2 and the runtime's NATIVE limit at 100, the wasm decision governs —
// the faulty actor restarts 3 times (restarts 0,1,2 allowed) then escalates to
// Down on the 4th trap. The browser analogue of S12
// c12_wasm_supervisor_restart_decision: the wasm control plane runs in the
// browser too.
test('c13_control_actor_governs_supervision: a wasm control-actor decides restart-vs-escalate', async ({
  page,
}) => {
  const result = await girderResult(page, 'control_policy')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.restarts).toBe(3) // wasm limit 2 (escalate when restarts>2), not the native 100
  expect(result.down).toBe(true)
  expect(result.events).toEqual([
    { actor: 'faulty', event: 'restarted', failure: 'trap', restarts: 1 },
    { actor: 'faulty', event: 'restarted', failure: 'trap', restarts: 2 },
    { actor: 'faulty', event: 'restarted', failure: 'trap', restarts: 3 },
    { actor: 'faulty', event: 'down', failure: 'trap', restarts: 3 },
  ])
})
