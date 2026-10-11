// Browser host implementation of `tegmentum:inflect/phonemizer.phonemize`
// (see wit/deps/tegmentum-inflect/phonemizer.wit). Semantically equivalent to
// crates/inflect-component-host/scripts/phonemize.js — takes normalized
// text, returns IPA phoneme text with clause-pause punctuation preserved.
// Wired into the Milestone 6 web demo by transpiling
// inflect.component.wasm with jco and pointing the phonemizer import at
// this module.
//
// Deps (declared in ./package.json so Node smoke tests can import it
//       directly; Agent A's `web/package.json` picks them up at merge):
//   - phonemizer ^1.2
//
// # Two deltas from the Node CLI's phonemizer path
//
// (1) Package. The CLI drives `piper-phonemize` (Node binding, filesystem
//     espeak-ng-data) via a subprocess; not usable in a browser worker.
//     This module uses the `phonemizer` npm package instead — same
//     espeak-ng backend, en-us voice, callable in-process from a Vite
//     bundle. Both wrap the same underlying eSpeak, so per-clause IPA
//     output is identical up to the punctuation delta below.
//
// (2) Punctuation. `piper-phonemize` preserves clause-pause marks
//     (`,`, `.`, `;`, `:`, `!`, `?`) in the returned IPA string. The
//     `phonemizer` package strips them and returns one array element
//     per clause instead. The model's symbol table treats those marks
//     as real trained tokens (they cue pauses/decay; loss is most audible
//     as a clipped-sounding sentence end), so we reinsert them here from
//     the input text — matching piper/espeak-ng's own behavior of
//     collapsing a repeated run (e.g. "...") down to its first character.
//     Ported from frontend/src/inflect.text.js:260-271.
//
// The component (crates/inflect-component/src/phonemes.rs) applies
// PHONEME_OVERRIDES after this returns; we do not.

// Safari <18.4 has no `Symbol.asyncIterator` on `ReadableStream` (pending
// https://github.com/xenova/phonemizer.js/pull/4). `phonemizer` needs one
// while its *module body* runs — it inflates the embedded espeak-ng data
// with
//   `for await (const chunk of blob.stream().pipeThrough(new DecompressionStream('gzip')))`
// Without this the loop throws, the rejection is unhandled, and the
// promise `phonemize()` later awaits never settles: the UI spins on
// "Generating speech..." forever with no error.
//
// Must run before `phonemizer` is imported. In an ES module `import`
// declarations are hoisted and evaluated before *any* other statement in
// the module body, so putting this polyfill after the import — or in a
// helper that runs before phonemize() is called — is too late. The
// original frontend split the polyfill into its own module for the same
// reason (see frontend/src/inflect.polyfills.js); an inline top-of-file
// side-effect works here because JS module evaluation is single-pass and
// there are no earlier imports in this file to reorder against.
if (typeof ReadableStream !== 'undefined' && !ReadableStream.prototype[Symbol.asyncIterator]) {
  ReadableStream.prototype[Symbol.asyncIterator] = async function* asyncIterator() {
    const reader = this.getReader();
    try {
      while (true) {
        const { value, done } = await reader.read();
        if (done) break;
        yield value;
      }
    } finally {
      reader.releaseLock();
    }
  };
}

import { phonemize as espeakPhonemize } from 'phonemizer';

const PAUSE_PUNCT_RE = /[,.;:!?]+/g;

// Pair up eSpeak's per-clause IPA segments with the clause-pause marks
// from the normalized input so the reassembled string looks like what
// piper-phonemize would have returned. If the counts don't align we fall
// back to plain join — better a missing pause than a mis-aligned one.
function reinsertClausePunctuation(normalized, segments) {
  if (!segments || segments.length === 0) return '';
  const marks = [...normalized.matchAll(PAUSE_PUNCT_RE)].map((m) => m[0][0]);
  const endsWithPause = /[,.;:!?]$/.test(normalized.trim());
  const expected = endsWithPause ? marks.length : marks.length + 1;
  if (segments.length !== expected) {
    return segments.join(' ');
  }
  return segments.map((seg, i) => (i < marks.length ? seg + marks[i] : seg)).join(' ');
}

/**
 * Phonemize a normalized English string into IPA phonemes with clause
 * punctuation preserved. Backs `tegmentum:inflect/phonemizer.phonemize`.
 *
 * @param {string} text  Normalized English text (post-normalize_text in
 *   the component). Empty strings are legal and return `''`.
 * @returns {Promise<string>}  IPA phoneme text. Rejects with an `Error`
 *   whose message carries the underlying failure; jco encodes that
 *   rejection into the WIT `Err(string)` case.
 */
export async function phonemize(text) {
  try {
    const segments = await espeakPhonemize(text ?? '', 'en-us');
    const combined = reinsertClausePunctuation(text ?? '', segments);
    return combined.replace(/\s+/g, ' ').trim();
  } catch (e) {
    // Re-throw as an Error with the underlying message so jco surfaces
    // it as the WIT `result<string, string>::err(string)` payload.
    const message = e && e.message ? e.message : String(e);
    throw new Error(`phonemize failed: ${message}`);
  }
}

// Default export mirrors the interface's shape — Agent A's jco glue can
// pass this object straight into the import table with
// `{ 'tegmentum:inflect/phonemizer': hostPhonemizer }` (or destructure the
// named export, whichever the generated bindings expect).
export default { phonemize };
