// @tegmentum/cognition — public entry point.
//
// Framework §9 + §10 (semantic-model queue slices 9a/10a).
// Ships:
//   - openCmp / openCmpFromUrl — parse a .cognition archive
//   - Cmp — handle for the parsed archive
//   - MemoryArtifactResolver / HuggingFaceXetResolver —
//     xet:// pointer resolution
//   - pipeline(task, model) — Transformers.js-shape facade
//   - TASK_TO_CAPABILITY — task-slug → capability TRI map
//
// See README.md for the slice split.

export { openCmp, openCmpFromUrl, Cmp } from './cmp.mjs';
export {
    parseXetPointer,
    MemoryArtifactResolver,
    HuggingFaceXetResolver,
    sha256Hex,
} from './resolver.mjs';
export { pipeline, Pipeline, TASK_TO_CAPABILITY } from './pipeline.mjs';
export { TASK_ADAPTERS, findAdapter } from './adapters.mjs';
export {
    WasmosBrowserInvoker,
    JcoInvoker,
    MockInvoker,
} from './invoker.mjs';
export { generate, generateStream, chat, embed, formatMessages } from './llm.mjs';
export {
    embed as embedCap,
    classify,
    detect,
    recognize,
    transcribe,
    synthesize,
    phonemize,
} from './capability.mjs';
export {
    ArtifactSourceError,
    InMemoryArtifactSource,
    BlobArtifactSource,
    OpfsArtifactSource,
    makeArtifactSourceRegistry,
    dispatchArtifactSourceCall,
    makeArtifactSourceRouter,
    ARTIFACT_SOURCE_INTERFACE_NAME,
    ARTIFACT_SOURCE_NUM_FUNCS,
} from './artifact-source.mjs';
// §55 model-first browser API — the shape the framework spec
// calls out: `const model = await cognition.load(ref); await model.transcribe(...)`
export {
    load,
    Model,
    CapabilityUnavailableError,
    LoadError,
} from './model.mjs';
