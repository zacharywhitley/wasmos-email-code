// SPDX-License-Identifier: Apache-2.0
//
// Capability probe for browser:crypto — the feature-creature side of
// this package. Async by design: SubtleCrypto is inherently async, so
// probing Ed25519 support requires an actual `generateKey` await.
// Under feature-creature-browser's `--async-imports` transpile
// pipeline, this probe is called via a `WebAssembly.Suspending`-wrapped
// import, so the guest's plain sync call transparently suspends while
// the promise resolves.

/**
 * @param {{ crypto?: Crypto | undefined } | undefined} env
 * @returns {Promise<{ state: 'available' | 'browser-missing', subfeatures?: Record<string, 'available' | 'browser-missing'> }>}
 */
export async function probe(env = {}) {
  const c = env?.crypto ?? (typeof crypto !== 'undefined' ? crypto : undefined)
  if (!c || !c.subtle) {
    return {
      state: 'browser-missing',
      subfeatures: {
        basic: 'browser-missing',
        'get-random-values': 'browser-missing',
        'random-uuid': 'browser-missing',
        ed25519: 'browser-missing',
      },
    }
  }

  // Ed25519 needs a real generateKey await — the SubtleCrypto API is
  // async, so no cheap sync probe suffices. Reject falls through to
  // browser-missing.
  let ed = 'browser-missing'
  try {
    const kp = await c.subtle.generateKey({ name: 'Ed25519' }, false, ['sign', 'verify'])
    if (kp) ed = 'available'
  } catch {
    // fall through
  }

  return {
    state: 'available',
    subfeatures: {
      basic: 'available',
      'get-random-values': typeof c.getRandomValues === 'function' ? 'available' : 'browser-missing',
      'random-uuid': typeof c.randomUUID === 'function' ? 'available' : 'browser-missing',
      ed25519: ed,
    },
  }
}
