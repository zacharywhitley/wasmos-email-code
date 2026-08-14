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

// S13 #2 gate `c13_proactive_tick` (increment 11, §2f): the proactive (non-
// reactive) path. The control-actor requests a cadence via ctl.set-timer at init;
// the runtime drives its `tick` on that interval, and the policy restarts the
// configured actor each tick. A never-failing actor is restarted purely by the
// timer — the control plane acting on a schedule, not on failure.
test('c13_proactive_tick: a timer-driven tick restarts an actor with no failure', async ({
  page,
}) => {
  const result = await girderResult(page, 'proactive_tick')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.restarts as number).toBeGreaterThanOrEqual(1)
})
