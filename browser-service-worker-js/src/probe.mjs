// SPDX-License-Identifier: Apache-2.0
//
// Capability probe for browser:service-worker. Reports which of the
// four documented layers (basic ServiceWorker, Background Sync,
// Periodic Sync, Push) the current engine ships. Chromium ships all
// four; Firefox and WebKit ship only base + push.

/**
 * @param {{ navigator?: Navigator | undefined, ServiceWorkerRegistration?: unknown } | undefined} env
 * @returns {{ state: 'available' | 'browser-missing', subfeatures?: Record<string, 'available' | 'browser-missing'> }}
 */
export function probe(env = {}) {
  const nav = env?.navigator ?? (typeof navigator !== 'undefined' ? navigator : undefined)
  const names = ['basic', 'sync', 'periodic-sync', 'push']
  if (!nav?.serviceWorker) {
    return {
      state: 'browser-missing',
      subfeatures: Object.fromEntries(names.map((n) => [n, 'browser-missing'])),
    }
  }
  const SWR =
    env?.ServiceWorkerRegistration ??
    (typeof ServiceWorkerRegistration !== 'undefined' ? ServiceWorkerRegistration : undefined)
  const proto = SWR?.prototype
  return {
    state: 'available',
    subfeatures: {
      basic: 'available',
      sync: proto && 'sync' in proto ? 'available' : 'browser-missing',
      'periodic-sync': proto && 'periodicSync' in proto ? 'available' : 'browser-missing',
      push: proto && 'pushManager' in proto ? 'available' : 'browser-missing',
    },
  }
}
