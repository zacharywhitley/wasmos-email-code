import { defineConfig } from 'vitest/config'

/**
 * Pure-JS unit tests for the shared host:js implementation.
 */
export default defineConfig({
  test: {
    include: ['test/**/*.test.ts'],
  },
})
