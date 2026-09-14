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

// S13 #2 gate `c13_actor_error_not_a_failure` (increment 7, §8.4): a graceful
// guest actor-error (a returned Err — surfaced as an `ActorErrorReturned`,
// not a wasm trap) is a handled reply, NOT a failure. The supervisor must not
// restart; the same incarnation keeps serving. Distinguishes the two ways a
// turn can "throw" in the browser (trap = WebAssembly.RuntimeError;
// actor-error = ActorErrorReturned).
test('c13_actor_error_not_a_failure: a graceful actor-error does not restart the actor', async ({
  page,
}) => {
  const result = await girderResult(page, 'actor_error')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.events).toEqual([]) // no restart, no Down
  expect(result.trace).toEqual([
    {
      actor: 'fallible',
      messageType: 'm',
      payload: 'fail',
      outcome: 'actor-error',
      error: '{"tag":"internal","val":"deliberate graceful error"}',
    },
    // Same incarnation still serves the next message.
    { actor: 'fallible', messageType: 'm', payload: 'ok', outcome: 'reply', reply: 'ok' },
  ])
})
