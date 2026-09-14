import { defineConfig } from 'vitest/config'

/**
 * Pure-JS unit tests for the shared host:js implementation.
 *
 * `test/deno/` and `test/bun/` contain suites for their respective
 * runners (matching filename convention *.deno.test.ts / *.bun.test.ts)
 * and must NOT be picked up by vitest — bun:test isn't resolvable
 * under Node, and Deno's `Deno.test` obviously isn't defined.
 */
export default defineConfig({
  test: {
    include: ['test/**/*.test.ts'],
    exclude: ['test/deno/**', 'test/bun/**', 'node_modules/**', 'dist/**'],
  },
})
