// Legacy entry — delegates to the unified cognition facade.
// Prefer `import { cognition } from './cognition.js'; await cognition.embed({ model: 'e5', ... })`.

import { makeEmbedWitService } from './_embed-wit-common.js';

export const getEmbedE5WitService = makeEmbedWitService('e5');
