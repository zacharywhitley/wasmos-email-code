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

// S13 #2 gate `c13_tier_a_auto_component` (Tier A, D4 — the residual): automatic
// instrumentation of a real girder:actor COMPONENT. The `spin` component (a
// CPU-bound infinite loop, no cooperation), instrumented at build time by
// wasm-opt --log-execution, is killed mid-loop by the runtime's injected
// log_execution past the deadline — threaded into the component's core via jco's
// `instantiateCore` seam. The component-pipeline integration the residual named.
test('c13_tier_a_auto_component: a CPU-bound component loop is auto-killed', async ({ page }) => {
  const result = await girderResult(page, 'tier_a_auto_component')
  expect(result.error ?? '', `runner error: ${result.error ?? ''}`).toBe('')
  expect(result.ok).toBe(true)
  expect(result.killed).toBe(true)
  expect(result.checks as number).toBeGreaterThan(1)
})
