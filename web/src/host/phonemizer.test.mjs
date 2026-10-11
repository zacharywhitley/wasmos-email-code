// Node smoke tests for ./phonemizer.js. Run with `node --test *.test.mjs`
// from this directory (see README.md).
//
// We don't assert on exact IPA — the espeak-ng backend can drift
// between phonemizer versions in trivial ways (stress marks moving one
// character). Instead we assert on the observable contract:
//
//   - `phonemize("")` returns `""` cleanly (component may hand us empty
//     text at chunk boundaries).
//   - `phonemize("Hello world")` returns a non-empty IPA string that
//     contains at least one common English IPA character.
//   - Clause-pause punctuation from the input reappears in the output —
//     this is the ported `reinsertClausePunctuation` behavior, and it's
//     the load-bearing delta from `piper-phonemize`.
//   - Repeated calls settle independently (no shared state that could
//     serialize UI callers).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { phonemize } from './phonemizer.js';

// Any of these appearing in the output is enough to confirm espeak-ng
// ran. Kept intentionally loose — this test isn't a linguistic audit.
const IPA_CHARACTERS = /[əɛɪɔɹʊʌæɜː]/;

test('phonemize("") returns empty string, no error', async () => {
  const out = await phonemize('');
  assert.equal(out, '');
});

test('phonemize("Hello world") returns non-empty IPA', async () => {
  const out = await phonemize('Hello world');
  assert.ok(out.length > 0, 'expected non-empty output');
  assert.ok(IPA_CHARACTERS.test(out), `expected IPA characters in ${JSON.stringify(out)}`);
});

test('clause punctuation is reinserted from input', async () => {
  const out = await phonemize('Hello, world. How are you?');
  // Comma, period, and question mark should all survive round-trip.
  // (The eSpeak backend strips them; reinsertClausePunctuation puts
  // them back from the input.)
  assert.ok(out.includes(','), `expected comma in ${JSON.stringify(out)}`);
  assert.ok(out.includes('.'), `expected period in ${JSON.stringify(out)}`);
  assert.ok(out.includes('?'), `expected question mark in ${JSON.stringify(out)}`);
});

test('repeated calls are independent', async () => {
  const [a, b] = await Promise.all([
    phonemize('one'),
    phonemize('two'),
  ]);
  assert.ok(a.length > 0);
  assert.ok(b.length > 0);
  assert.notEqual(a, b);
});
