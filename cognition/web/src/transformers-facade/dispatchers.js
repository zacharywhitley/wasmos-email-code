// Driver dispatch — turns a resolved TaskBinding + model bytes into
// a callable Transformers.js-shape pipeline function.
//
// The dispatch layer is deliberately per-driver: each driver
// module already exposes its own `provideModelBytes` +
// `get*Service()` shape, so a small wrapper per driver is much
// less code than a single generic bridge.
//
// The driver-import layer is guarded by `injectDrivers()` for
// tests so a unit test can supply fake driver modules without
// touching the real adopt-mode wasm pipeline.

/** @typedef {import('./tasks.js').TaskBinding} TaskBinding */

/** @typedef {{
 *   embed: null | { provideModelBytes: Function, getEmbedService: Function },
 *   gliner: null | { provideModelBytes: Function, getGlinerService: Function },
 *   speech: null | { synthesize: Function },
 *   llama: null | { generate: Function },
 * }} DriverBundle */

/** @type {DriverBundle} */
const _drivers = {
  embed: null,
  gliner: null,
  speech: null,
  llama: null,
};

/**
 * Provide a driver bundle for tests. In production the facade
 * dynamically imports the real driver modules the first time a
 * task fires.
 * @param {Partial<DriverBundle>} drivers
 */
export function injectDrivers(drivers) {
  Object.assign(_drivers, drivers);
}

/**
 * Reset any injected drivers. Tests SHOULD call this in an
 * afterEach.
 */
export function resetDrivers() {
  for (const k of Object.keys(_drivers)) _drivers[k] = null;
}

async function loadDriver(key) {
  if (_drivers[key]) return _drivers[key];
  switch (key) {
    case 'embed':
      return await import('../runtime/embed.js');
    case 'gliner':
      return await import('../runtime/gliner.js');
    case 'speech':
      return await import('../runtime/speech.js');
    case 'llama':
      return await import('../runtime/llama-runtime-impl.js');
    default:
      throw new Error(`unknown driver key ${key}`);
  }
}

/**
 * Build the pipeline callable for one task binding.
 *
 * @param {TaskBinding} binding
 * @param {{ onnxBytes?: Uint8Array, tokenizerBytes?: Uint8Array,
 *           modelBytes?: Uint8Array }} modelPayload
 * @returns {Promise<Function>} an async function that takes the
 *   task's input and returns its Transformers.js-shape output.
 */
export async function buildPipeline(binding, modelPayload) {
  const driver = await loadDriver(binding.driver);
  switch (binding.driver) {
    case 'embed': {
      if (!modelPayload.onnxBytes || !modelPayload.tokenizerBytes) {
        throw new Error(
          'feature-extraction requires { onnxBytes, tokenizerBytes } in modelPayload',
        );
      }
      await driver.provideModelBytes(getModelName(binding), {
        onnxBytes: modelPayload.onnxBytes,
        tokenizerBytes: modelPayload.tokenizerBytes,
      });
      const svc = await driver.getEmbedService();
      // Transformers.js's feature-extraction returns
      // { data: Float32Array, dims: [...] }. Fold `embed(text)`
      // into that shape.
      return async function embedPipeline(text, _options) {
        const raw = await svc.embed(text);
        return {
          data: Float32Array.from(raw),
          dims: [1, raw.length],
        };
      };
    }
    case 'gliner': {
      if (!modelPayload.onnxBytes || !modelPayload.tokenizerBytes) {
        throw new Error(
          'token-classification requires { onnxBytes, tokenizerBytes } in modelPayload',
        );
      }
      await driver.provideModelBytes(getModelName(binding), {
        onnxBytes: modelPayload.onnxBytes,
        tokenizerBytes: modelPayload.tokenizerBytes,
      });
      const svc = await driver.getGlinerService();
      // Transformers.js's token-classification returns
      // [{ entity, score, index, word, start, end }, ...].
      return async function tokenClassifyPipeline(text, options) {
        const { labels = [], threshold = 0.5 } = options ?? {};
        const spans = await svc.predictEntities(text, { labels, threshold });
        return spans.map((s) => ({
          entity: s.label,
          score: s.score,
          start: s.start,
          end: s.end,
          word: text.slice(s.start, s.end),
        }));
      };
    }
    case 'speech': {
      // Speech uses the adopt-pipeline boot flow — the driver
      // module owns the model plumbing internally.
      return async function speechPipeline(text, _options) {
        const audio = await driver.synthesize(text);
        return {
          audio: audio.samples,
          sampling_rate: audio.sampleRate,
        };
      };
    }
    case 'llama': {
      return async function generatePipeline(prompt, options) {
        const out = await driver.generate(prompt, options ?? {});
        return [{ generated_text: out.text }];
      };
    }
    default:
      throw new Error(`no dispatcher for driver ${binding.driver}`);
  }
}

/**
 * The three-slash HF `owner/name` form is the driver's own model
 * identity. Whitelist which model each driver accepts so the
 * facade fails loudly when the caller asks for a repo the driver
 * doesn't know how to load.
 * @param {TaskBinding} binding
 */
function getModelName(binding) {
  switch (binding.driver) {
    case 'embed':
      return 'nomic-embed-text-v1.5';
    case 'gliner':
      return 'gliner_medium-v2.1';
    default:
      throw new Error(`no model-name binding for driver ${binding.driver}`);
  }
}
