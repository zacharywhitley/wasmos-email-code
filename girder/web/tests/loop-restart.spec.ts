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

// S13 #2 gate `c13_loop_actor_restart` (increment 13, §8.3/§8.5): a loop-actor
// trap is supervised like a turn trap — restart (re-run) up to the limit, then
// Down. loop-echo panics on "trap"; with limit 1 it restarts once then escalates.
test('c13_loop_actor_restart: a trapping loop-actor restarts to a limit, then Down', async ({
  page,
}) => {
  const result = await girderResult(page, 'loop_restart')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.restarts).toBe(1)
  expect(result.down).toBe(true)
  expect(result.events).toEqual([
    { actor: 'echo', event: 'restarted', failure: 'trap', restarts: 1 },
    { actor: 'echo', event: 'down', failure: 'trap', restarts: 1 },
  ])
})
