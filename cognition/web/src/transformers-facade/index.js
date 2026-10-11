// §33 Transformers.js compatibility facade.
//
// Public entry point mirrors Transformers.js's `pipeline(task, model)`:
//
//   ```
//   import { pipeline } from '@tegmentum/cognition';
//   const pipe = await pipeline('feature-extraction',
//                               'nomic-ai/nomic-embed-text-v1.5',
//                               { modelPayload: { onnxBytes, tokenizerBytes } });
//   const out = await pipe('hello world');
//   ```
//
// The facade is intentionally thin: task strings resolve to a
// Cognition capability + driver via `./tasks.js`, then
// `./dispatchers.js` produces a callable whose input/output shape
// matches the equivalent Transformers.js pipeline.
//
// The model-bytes seam (§55 browser API) is explicit here — the
// caller is expected to have fetched the model artifacts via a
// user-provided fetcher (OPFS-cached HF download, file upload,
// xet-cache) BEFORE calling `pipeline()`. Auto-fetching from the
// Hub is deferred until §54 distributed cache lands.

import { resolveTask, listSupportedTasks } from './tasks.js';
import { buildPipeline } from './dispatchers.js';

/**
 * @typedef {Object} PipelineOptions
 * @property {{ onnxBytes?: Uint8Array,
 *              tokenizerBytes?: Uint8Array,
 *              modelBytes?: Uint8Array }} [modelPayload]
 *   Model artifact bytes. Each driver reads a specific shape (see
 *   `dispatchers.js`).
 */

/**
 * Transformers.js-shape entry point. Returns an async callable
 * whose input/output type matches the requested task.
 *
 * @param {string} task     Task string — canonical or alias (see §35).
 * @param {string=} model   Model repo id (`owner/name`). Currently
 *   informational — each driver is pinned to a specific model.
 * @param {PipelineOptions} [options]
 * @returns {Promise<Function>}
 */
export async function pipeline(task, model, options = {}) {
  const binding = resolveTask(task);
  if (!binding) {
    throw new Error(
      `pipeline: unsupported task ${JSON.stringify(task)}. Supported: ${listSupportedTasks().join(', ')}`,
    );
  }
  if (options.modelPayload == null) {
    throw new Error(
      `pipeline(${task}): options.modelPayload is required — this facade does not fetch model bytes on your behalf. See web/src/runtime/xet-model-fetch.js for a fetcher.`,
    );
  }
  return await buildPipeline(binding, options.modelPayload);
}

// Re-export helpers for downstream integrators.
export { resolveTask, listSupportedTasks } from './tasks.js';
export { injectDrivers, resetDrivers } from './dispatchers.js';
