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

// S13 #2 gate `c13_supervision_restart` (increment 4, Tier C): a faulty actor
// traps; the BrowserRuntime restarts it as a fresh incarnation up to the limit,
// then it goes Down (§8.3/§8.5). Proves trap detection + bounded restart +
// incarnation cycling + recovery, in the browser — the supervision half of the
// runtime-plane that pairs with the Tier-C scheduler.
test('c13_supervision_restart: a trapping actor is restarted to a limit, then Down', async ({
  page,
}) => {
  const result = await girderResult(page, 'supervision')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.restarts).toBe(2)
  expect(result.down).toBe(true)
  // Two restarts on traps, then Down once the limit is exceeded (§8.3).
  expect(result.events).toEqual([
    { actor: 'faulty', event: 'restarted', failure: 'trap', restarts: 1 },
    { actor: 'faulty', event: 'restarted', failure: 'trap', restarts: 2 },
    { actor: 'faulty', event: 'down', failure: 'trap', restarts: 2 },
  ])
})
