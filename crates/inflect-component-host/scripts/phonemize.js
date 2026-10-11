#!/usr/bin/env node
// Milestone 4 host-side phonemizer. Reads text from argv[2] and prints IPA
// phonemes to stdout. Called across process boundaries by the Wasmtime host
// implementation of `tegmentum:inflect/phonemizer.phonemize` — see
// crates/inflect-component-host/src/host/phonemizer.rs and
// docs/milestone-4-plan.md §4.C for why this ships as a subprocess for
// Milestone 4.
//
// Node resolves modules from the script's own directory by default, but
// this script lives in the cognition repo while `piper-phonemize` is
// installed in the sibling inflect-tts checkout. Resolve from the current
// working directory (the caller sets it to that install) so `node …
// phonemize.js` picks up the right module regardless of where the script
// itself lives.
//
// Deleted when sub-task 4.6 lands (espeak-ng bundled into the component).

'use strict';

const { createRequire } = require('module');
const path = require('path');

const requireFromCwd = createRequire(path.join(process.cwd(), 'package.json'));
const piperPhonemize = requireFromCwd('piper-phonemize');

const text = process.argv[2] ?? '';
const sentences = piperPhonemize.phonemizeToString(text, 'en-us');
process.stdout.write((sentences || []).join(' '));
