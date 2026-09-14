// Node.js entry point for the tree-sitter-wasmos-policy grammar.
//
// Consumers use this as:
//
//   const Parser = require('tree-sitter');
//   const WasmOSPolicy = require('tree-sitter-wasmos-policy');
//   const parser = new Parser();
//   parser.setLanguage(WasmOSPolicy);
//
// The native addon is built via `node-gyp` from `bindings/node/binding.cc`
// against the generated `src/parser.c`. The addon exports a single
// tree-sitter `Language` handle.

const root = require('path').join(__dirname, '..', '..');

module.exports = require('node-gyp-build')(root);

try {
  module.exports.nodeTypeInfo = require('../../src/node-types.json');
} catch (_) {
  // node-types.json is optional; ignore if the grammar was published
  // without it.
}
