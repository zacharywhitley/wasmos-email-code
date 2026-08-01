// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Stub for any `import('node:...')` calls encountered in browser
// bundles. The wrapper's jco-transpiled session.js dynamically imports
// `node:fs/promises` inside an `if (isNode)` guard — code that never
// runs in a browser bundle, but Webpack still needs SOMETHING resolvable
// at build time. See webpack.config.js NormalModuleReplacementPlugin.

throw new Error(
    'node: scheme import invoked in a browser bundle — this stub should never be reached at runtime.',
);
