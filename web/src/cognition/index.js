// @tegmentum/cognition — top-level barrel.
//
// One import surface for the Cognition Semantic Model
// Framework's browser client.  Currently re-exports the
// `pipeline` factory (queue item #10) and every
// per-capability client that fronts a capability.
//
// Callers who reach here from `import
// '@tegmentum/cognition'` get the same shape as the
// in-workspace `web/src/cognition/` path.

export { pipeline, registerTask, registerModel, catalog } from './pipeline.js';
export {
    DecisionClient,
    DecisionError,
    openDecision,
} from '../decision/index.js';
