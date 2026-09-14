import { defineConfig, devices } from '@playwright/test'

// S13 #2 gate `c13_actor_turn_in_browser`. Chromium-only for the walking
// skeleton; firefox/webkit added once the path is stable. The vite dev server
// is started/torn down by Playwright.
export default defineConfig({
  testDir: './tests',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 2 : 0,
  reporter: 'list',
  use: {
    baseURL: 'http://localhost:4319',
    trace: 'on-first-retry',
  },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
  webServer: {
    command: 'npm run dev',
    url: 'http://localhost:4319',
    reuseExistingServer: !process.env.CI,
    timeout: 120000,
  },
})
