#!/usr/bin/env node
// Copies the Inflect Nano ONNX artifacts into web/public/models/inflect-nano/
// so the browser can fetch them at ./models/inflect-nano/{encoder,decoder}.onnx
// and .../config.json. Milestone 6, Agent A brief §A.3.
//
// Model source: the sibling `inflect-tts` checkout's inference-nodejs models
// directory. Same convention as crates/inflect-component-host/src/host/
// phonemizer.rs — honor $INFLECT_TTS_ROOT if set, otherwise use the default
// local path.
//
// Failure mode: prints a helpful message and exits non-zero if the source
// directory doesn't exist. Never checks the ONNX bytes into git — they're
// ~15 MB and public/models/ is gitignored.

import { existsSync, mkdirSync, copyFileSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = dirname(HERE);
const DEST = join(WEB_ROOT, 'public', 'models', 'inflect-nano');

const DEFAULT_ROOT = '/Users/zacharywhitley/git/inflect-tts';
const ROOT = process.env.INFLECT_TTS_ROOT || DEFAULT_ROOT;
const SRC = join(ROOT, 'inference-nodejs', 'models', 'nano');

// manifest.json is optional — older inflect-tts checkouts don't have it,
// and the inflect-component provider gracefully falls back to
// input_names introspection when the manifest is absent. Marked so the
// existence check below doesn't hard-fail on legacy trees.
const FILES = [
  { name: 'encoder.onnx', required: true },
  { name: 'decoder.onnx', required: true },
  { name: 'config.json',  required: true },
  { name: 'manifest.json', required: false },
];

function fail(message) {
  process.stderr.write(`copy-models: ${message}\n`);
  process.exit(1);
}

if (!existsSync(SRC)) {
  fail(
    [
      `source directory not found: ${SRC}`,
      `expected the Inflect Nano model at $INFLECT_TTS_ROOT/inference-nodejs/models/nano/`,
      `set INFLECT_TTS_ROOT to your inflect-tts checkout, or clone it to ${DEFAULT_ROOT}.`,
    ].join('\n  '),
  );
}

for (const spec of FILES) {
  const srcFile = join(SRC, spec.name);
  if (!existsSync(srcFile) && spec.required) {
    fail(`missing expected model file: ${srcFile}`);
  }
}

mkdirSync(DEST, { recursive: true });

let copied = 0;
for (const spec of FILES) {
  const srcFile = join(SRC, spec.name);
  if (!existsSync(srcFile)) continue;
  const dstFile = join(DEST, spec.name);
  copyFileSync(srcFile, dstFile);
  const { size } = statSync(dstFile);
  process.stdout.write(`  ${spec.name}  ${(size / 1024 / 1024).toFixed(2)} MiB\n`);
  copied++;
}

process.stdout.write(`copied ${copied} files into ${DEST}\n`);
