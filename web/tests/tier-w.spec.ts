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

// S13 #2 gate `c13_tier_w_turn` (increment 10, D4a): a worker-isolated actor — a
// healthy turn round-trips through its own Web Worker (the polyfill substrate
// runs inside the worker too).
test('c13_tier_w_turn: a worker-isolated actor serves a turn', async ({ page }) => {
  const result = await girderResult(page, 'tier_w_turn')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.killed).toBe(false)
  expect(result.text).toBe('in-a-worker')
})

// S13 #2 gate `c13_tier_w_terminate` (increment 10, D4a): the runaway kill Tier C
// cannot do. A spin-actor loops forever in its own worker; the deadline fires and
// the host terminate()s the worker (DeadlineExceeded, §8.4) — preemption-grade
// isolation via Worker.terminate(), the D4 escape for the unbounded.
test('c13_tier_w_terminate: a runaway worker actor is killed by terminate()', async ({ page }) => {
  const result = await girderResult(page, 'tier_w_terminate')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.killed).toBe(true)
})
