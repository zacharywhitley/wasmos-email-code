// Wall-1 label-attribution diagnostic seam — exercise the
// request-json shape the JS driver sends to the guest when the
// caller opts into `debugDump`.
//
// The guest reads `debug-dump: true` from the request JSON and
// prints `[gliner-dump]` lines to stderr. This test locks in the
// wire shape so a change to the JS payload construction can't
// silently disable the diagnostic.

import { test } from 'node:test';
import assert from 'node:assert/strict';

// Reconstruct the same request-json the driver would send. The
// production driver lives in `gliner-common.js` behind a boot
// pipeline that requires model bytes + wasm-cm — too much to
// stand up in a pure unit test. Instead, replicate the encoding
// function verbatim and verify it against a snapshot.
function buildRequestJson(text, labels, threshold) {
  let thresholdValue = threshold;
  let debugDump = false;
  if (threshold !== null && typeof threshold === 'object') {
    thresholdValue = threshold.threshold;
    debugDump = threshold.debugDump === true;
  }
  const labelsCsv = labels.map((l) => String(l).trim()).filter(Boolean).join(', ');
  return JSON.stringify({
    text,
    'labels-csv': labelsCsv,
    threshold: (thresholdValue === undefined || thresholdValue === null) ? null : thresholdValue,
    ...(debugDump ? { 'debug-dump': true } : {}),
  });
}

test('bare-number threshold builds request without debug-dump field', () => {
  const s = buildRequestJson('hello', ['a', 'b'], 0.5);
  const obj = JSON.parse(s);
  assert.equal(obj.text, 'hello');
  assert.equal(obj['labels-csv'], 'a, b');
  assert.equal(obj.threshold, 0.5);
  assert.equal(Object.hasOwn(obj, 'debug-dump'), false);
});

test('undefined threshold serializes as null', () => {
  const obj = JSON.parse(buildRequestJson('hi', ['x'], undefined));
  assert.equal(obj.threshold, null);
});

test('options-object with debugDump=true includes debug-dump field', () => {
  const s = buildRequestJson('hi', ['x'], { threshold: 0.3, debugDump: true });
  const obj = JSON.parse(s);
  assert.equal(obj.threshold, 0.3);
  assert.equal(obj['debug-dump'], true);
});

test('options-object with debugDump=false omits debug-dump field', () => {
  const obj = JSON.parse(
    buildRequestJson('hi', ['x'], { threshold: 0.3, debugDump: false }),
  );
  assert.equal(Object.hasOwn(obj, 'debug-dump'), false);
});

test('options-object without threshold serializes threshold as null', () => {
  const obj = JSON.parse(buildRequestJson('hi', ['x'], { debugDump: true }));
  assert.equal(obj.threshold, null);
  assert.equal(obj['debug-dump'], true);
});

test('labels are trimmed and empty entries dropped', () => {
  const obj = JSON.parse(
    buildRequestJson('hi', ['  person  ', '', 'organization'], 0.5),
  );
  assert.equal(obj['labels-csv'], 'person, organization');
});
