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

// S13 #2 gate `c13_tier_a_fairness` (Tier A, D4): mid-turn fairness in a SHARED
// context. Two actors with long bounded turns yield at `@yield` between chunks;
// the runtime interleaves them, so one long turn no longer monopolizes the
// context — what cooperative Tier C couldn't do for a single long turn.
test('c13_tier_a_fairness: long turns interleave at yields in a shared context', async ({ page }) => {
  const result = await girderResult(page, 'tier_a_fairness')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
})

// S13 #2 gate `c13_tier_a_kill` (Tier A, D4): mid-turn kill in a SHARED context,
// no Web Worker. An actor yields forever; past its turn deadline the runtime
// kills it AT a yield (by rejecting it) — DeadlineExceeded without terminate().
test('c13_tier_a_kill: a yielding runaway is killed mid-turn without a worker', async ({ page }) => {
  const result = await girderResult(page, 'tier_a_kill')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.down).toBe(true)
})
