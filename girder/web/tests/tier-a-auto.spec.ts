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

// S13 #2 gate `c13_tier_a_auto_instrument` (Tier A, D4 — automatic): a vanilla
// tight INFINITE loop with NO source cooperation is instrumented at build time by
// `wasm-opt --log-execution` (a yield call at every loop header), then made fair +
// killable by the runtime's JSPI yield hook — DeadlineExceeded in a shared
// context, the actor never having cooperated. The BEAM-faithful upgrade: the
// runtime inserts the reduction boundaries, not the actor.
test('c13_tier_a_auto_instrument: an uninstrumented tight loop is auto-yielded and killed', async ({
  page,
}) => {
  const result = await girderResult(page, 'tier_a_auto')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.killed).toBe(true)
  expect(result.yields as number).toBeGreaterThan(1) // auto-inserted yields fired
})
