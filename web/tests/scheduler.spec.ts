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

// S13 #2 gate `c13_scheduler_relay` (increment 3, Tier C): the BrowserRuntime
// runs two actors in a shared context. `fwd` relays its message to `sink` via
// host.send; the cooperative scheduler routes the send into sink's mailbox and
// runs sink's turn. Proves the registry + mailbox + turn-boundary scheduler
// (§5.4) — the Tier-C core that makes `send` actually deliver.
test('c13_scheduler_relay: the Tier-C scheduler routes a send between two actors', async ({
  page,
}) => {
  const result = await girderResult(page, 'scheduler_relay')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  // Two turns ran (fwd, then the routed sink turn), then the system went quiet.
  expect(result.trace).toEqual([
    { actor: 'fwd', messageType: 'start', payload: 'relay-me', outcome: 'reply', reply: 'forwarded' },
    {
      actor: 'sink',
      messageType: 'forwarded',
      payload: 'relay-me',
      outcome: 'reply',
      reply: 'relay-me',
    },
  ])
})
