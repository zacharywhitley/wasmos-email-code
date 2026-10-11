// §35 generic task aliases — maps Transformers.js `task` strings
// to a canonical Cognition capability descriptor plus which
// adopt-mode driver handles it.
//
// A "task" here is what the caller of `pipeline(task, model)` types.
// A "capability" is the Cognition TRI (e.g. `cognition:embed@1.0.0`)
// the resolved model exports. A "driver key" points at the
// adopt-mode driver module the facade dynamically imports to run
// the workload.
//
// Adding a new task: add one row here. Adding a new capability: add
// its driver under `web/src/runtime/` and wire it up as a case in
// `dispatchers.js`.

/** @typedef {'embed'|'gliner'|'speech'|'llama'} DriverKey */

/**
 * @typedef {Object} TaskBinding
 * @property {string} canonicalTask   Canonical HF/Transformers.js task string.
 * @property {string} capability      Cognition capability TRI this task binds to.
 * @property {DriverKey} driver       Which adopt-mode driver runs it.
 * @property {string[]=} aliases      Extra strings the facade accepts as this task.
 */

/** @type {TaskBinding[]} */
export const TASK_BINDINGS = [
  {
    canonicalTask: 'feature-extraction',
    capability: 'cognition:embed@1.0.0',
    driver: 'embed',
    aliases: ['embeddings', 'sentence-similarity'],
  },
  {
    canonicalTask: 'token-classification',
    capability: 'cognition:token-classify@1.0.0',
    driver: 'gliner',
    aliases: ['ner'],
  },
  {
    canonicalTask: 'text-to-speech',
    capability: 'tegmentum:ai/speech@0.1.0',
    driver: 'speech',
    aliases: ['tts'],
  },
  {
    canonicalTask: 'text-generation',
    capability: 'cognition:generate-text@1.0.0',
    driver: 'llama',
    aliases: ['completion'],
  },
];

/**
 * Look up a task binding by task string. Accepts canonical name
 * or any alias. Case-insensitive.
 * @param {string} task
 * @returns {TaskBinding|null}
 */
export function resolveTask(task) {
  if (typeof task !== 'string') return null;
  const key = task.toLowerCase().trim();
  for (const b of TASK_BINDINGS) {
    if (b.canonicalTask === key) return b;
    if (b.aliases?.includes(key)) return b;
  }
  return null;
}

/**
 * List every task string the facade recognizes (canonical +
 * aliases). Used by the "unsupported task" error message so the
 * caller can see valid options.
 * @returns {string[]}
 */
export function listSupportedTasks() {
  const out = [];
  for (const b of TASK_BINDINGS) {
    out.push(b.canonicalTask);
    if (b.aliases) out.push(...b.aliases);
  }
  return out;
}
