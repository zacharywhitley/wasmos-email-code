#!/usr/bin/env node
// Small CLI over web/test/lib/bench-legs-manifest.mjs. Emits a
// tab-delimited row for shell consumers so bash aggregators can
// retire the LEG_GOLD_ARGMAX / LEG_GOLD_ARGMAX_VALUE parallel
// arrays. Task #1167 first-mile.
//
// Usage:
//   node scripts/lib/bench-legs-query.mjs names
//     → newline-separated list of leg names (matches LEG_NAMES).
//   node scripts/lib/bench-legs-query.mjs gold-argmax
//     → newline-separated argmax gold, "-" for null.
//   node scripts/lib/bench-legs-query.mjs gold-argmax-value
//     → newline-separated argmax_value gold, "-" for null.
//   node scripts/lib/bench-legs-query.mjs runner-script <leg>
//     → the leg's bash runner path.
//   node scripts/lib/bench-legs-query.mjs runner-args <leg>
//     → NUL-separated list of runner args (empty for legs with none).
//       NUL keeps embedded spaces safe.
//   node scripts/lib/bench-legs-query.mjs field <leg> <field>
//     → single value for one leg (name / engine / composed /
//       modelTri / imageTri / imageArgmax / imageArgmaxValue /
//       runnerScript).

import { fileURLToPath } from 'node:url';
import { dirname, resolve as pathResolve } from 'node:path';

const __dirname = dirname(fileURLToPath(import.meta.url));
const manifestUrl = new URL(
  pathResolve(__dirname, '..', '..', 'web', 'test', 'lib', 'bench-legs-manifest.mjs'),
  'file:',
).href;

const { legs, legsByName } = await import(manifestUrl);

const cmd = process.argv[2];
const goldOr = (v) => (v == null ? '-' : String(v));

switch (cmd) {
  case 'names':
    for (const leg of legs) console.log(leg.name);
    break;
  case 'gold-argmax':
    for (const leg of legs) console.log(goldOr(leg.imageArgmax));
    break;
  case 'gold-argmax-value':
    for (const leg of legs) console.log(goldOr(leg.imageArgmaxValue));
    break;
  case 'runner-script': {
    const legName = process.argv[3];
    if (!legName) {
      console.error('runner-script: usage: runner-script <leg>');
      process.exit(2);
    }
    const leg = legsByName[legName];
    if (!leg) {
      console.error(`runner-script: unknown leg: ${legName}`);
      process.exit(1);
    }
    console.log(leg.runnerScript ?? '');
    break;
  }
  case 'runner-args': {
    const legName = process.argv[3];
    if (!legName) {
      console.error('runner-args: usage: runner-args <leg>');
      process.exit(2);
    }
    const leg = legsByName[legName];
    if (!leg) {
      console.error(`runner-args: unknown leg: ${legName}`);
      process.exit(1);
    }
    process.stdout.write((leg.runnerArgs ?? []).join('\0'));
    break;
  }
  case 'field': {
    const legName = process.argv[3];
    const field = process.argv[4];
    if (!legName || !field) {
      console.error('field: usage: field <leg> <field>');
      process.exit(2);
    }
    const leg = legsByName[legName];
    if (!leg) {
      console.error(`field: unknown leg: ${legName}`);
      process.exit(1);
    }
    if (!(field in leg)) {
      console.error(`field: unknown field: ${field}`);
      process.exit(1);
    }
    console.log(goldOr(leg[field]));
    break;
  }
  default:
    console.error('usage: names | gold-argmax | gold-argmax-value | runner-script <leg> | runner-args <leg> | field <leg> <field>');
    process.exit(2);
}
