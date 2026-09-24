// SPDX-License-Identifier: Apache-2.0
//
// Capability probe for browser:storage — async by design because
// StorageManager.estimate() is async. Reports both the presence of
// the methods (basic, estimate, persist, directory) and the async
// values (estimate-values, usage-details).

/**
 * @param {{ navigator?: Navigator | undefined } | undefined} env
 * @returns {Promise<{ state: 'available' | 'browser-missing', subfeatures?: Record<string, 'available' | 'browser-missing'> }>}
 */
export async function probe(env = {}) {
  const nav = env?.navigator ?? (typeof navigator !== 'undefined' ? navigator : undefined)
  const s = nav?.storage
  const names = ['basic', 'estimate', 'estimate-values', 'usage-details', 'persist', 'directory']
  if (!s) {
    return {
      state: 'browser-missing',
      subfeatures: Object.fromEntries(names.map((n) => [n, 'browser-missing'])),
    }
  }
  let estimateValues = 'browser-missing'
  let usageDetails = 'browser-missing'
  if (typeof s.estimate === 'function') {
    try {
      const est = await s.estimate()
      if (est && (typeof est.quota === 'number' || typeof est.usage === 'number')) {
        estimateValues = 'available'
      }
      if (est?.usageDetails && Object.keys(est.usageDetails).length > 0) {
        usageDetails = 'available'
      }
    } catch {
      // fall through
    }
  }
  return {
    state: 'available',
    subfeatures: {
      basic: 'available',
      estimate: typeof s.estimate === 'function' ? 'available' : 'browser-missing',
      'estimate-values': estimateValues,
      'usage-details': usageDetails,
      persist: typeof s.persist === 'function' ? 'available' : 'browser-missing',
      directory: typeof s.getDirectory === 'function' ? 'available' : 'browser-missing',
    },
  }
}
