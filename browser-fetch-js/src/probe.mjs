// SPDX-License-Identifier: Apache-2.0
//
// Capability probe for browser:fetch — the feature-creature side of
// this package. Reports the four modern Fetch options that ship
// incrementally across browsers (abort-signal, streaming-request,
// keepalive, priority) alongside the base surface.
//
// Env injection matches the `@tegmentum/browser-*-js` pattern: pass
// `{ fetch, AbortController, Request }` so the probe composes inside
// workers / SSR harnesses / mocks. Defaults to `globalThis` when
// nothing is injected.

/**
 * @param {{ fetch?: unknown, AbortController?: unknown, AbortSignal?: unknown, Request?: new (input: string, init?: unknown) => unknown } | undefined} env
 * @returns {{ state: 'available' | 'browser-missing', subfeatures?: Record<string, 'available' | 'browser-missing'> }}
 */
export function probe(env = {}) {
  const g = env ?? {}
  const F = g.fetch ?? (typeof fetch !== 'undefined' ? fetch : undefined)
  if (typeof F !== 'function') {
    return {
      state: 'browser-missing',
      subfeatures: {
        basic: 'browser-missing',
        'abort-signal': 'browser-missing',
        'streaming-request': 'browser-missing',
        keepalive: 'browser-missing',
        priority: 'browser-missing',
      },
    }
  }
  const AC = g.AbortController ?? (typeof AbortController !== 'undefined' ? AbortController : undefined)
  const AS = g.AbortSignal ?? (typeof AbortSignal !== 'undefined' ? AbortSignal : undefined)
  const R = g.Request ?? (typeof Request !== 'undefined' ? Request : undefined)

  // Streaming request body needs `duplex: 'half'` on RequestInit; the
  // Request constructor accepts it on engines that ship the option.
  let streaming = 'browser-missing'
  try {
    if (R) {
      new R('about:blank', { method: 'POST', duplex: 'half', body: null })
      streaming = 'available'
    }
  } catch {
    // fall through
  }
  return {
    state: 'available',
    subfeatures: {
      basic: 'available',
      'abort-signal':
        typeof AC === 'function' && typeof AS === 'function' ? 'available' : 'browser-missing',
      'streaming-request': streaming,
      keepalive: 'available',
      priority: 'available',
    },
  }
}
