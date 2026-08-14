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

// S13 #2 gate `c13_tier_a_component_fair` (Tier A — the final residual): component
// mid-turn FAIRNESS + kill via JSPI. The `spin-fair` component was selectively
// instrumented (only `handle` suspends — yields neutralized in the non-promising
// ABI plumbing), so its loop yields to the event loop each iteration (mid-turn
// fairness, multiple suspending yields) and is killed at a yield past the deadline
// — a real component, shared context, no worker, no source cooperation.
test('c13_tier_a_component_fair: a component yields mid-turn (JSPI) and is killed', async ({
  page,
}) => {
  const result = await girderResult(page, 'tier_a_component_fair')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.killed).toBe(true)
  expect(result.yields as number).toBeGreaterThan(1) // multiple mid-turn suspensions = fairness
})
