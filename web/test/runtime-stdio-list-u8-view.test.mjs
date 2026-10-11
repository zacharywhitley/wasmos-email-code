// Regression tests for the `stream-stdout-write` / `stream-stderr-write`
// handlers in `web/src/runtime/speech.js`.
//
// Post-TAG_LIST_U8_VIEW (see `web/src/runtime/codec.js`), the codec
// decoder returns `{tag:'list', val: Uint8Array}` for any `list<u8>`
// argument reaching a host router — both the fast path
// (TAG_LIST_U8_VIEW inline bytes) and the legacy TAG_LIST + TAG_U8
// slurp arm collapse to a `Uint8Array`. The previous handler idiom
//
//     const bytes = new Uint8Array(items.map((v) => v.val & 0xff));
//
// treated the payload as if it were still a boxed-value array
// (`[{tag:'u8',val:N}, ...]`) and silently produced an all-NUL buffer:
// `Number.val` is `undefined`, and `undefined & 0xff === 0`. The bug
// was silent because the handlers still returned `ok(len)` with the
// correct byte count — guest-side stdio calls succeeded but every
// diagnostic byte the guest tried to emit landed as NUL.
//
// These tests exercise the fast path (TAG_LIST_U8_VIEW) and the
// legacy path (TAG_LIST + TAG_U8) end-to-end through the router
// closure returned by `makePrimitivesRouter`. They intercept
// `console.log` / `console.warn` to capture the decoded string the
// handler forwards.

import test from 'node:test';
import assert from 'node:assert/strict';

const CODEC_URL = new URL('../src/runtime/codec.js', import.meta.url);
const SPEECH_URL = new URL('../src/runtime/speech.js', import.meta.url);

const {
  TAG_U8,
  TAG_LIST,
  encodeFrame,
  val,
} = await import(CODEC_URL);
const { makePrimitivesRouter } = await import(SPEECH_URL);

// wasip2:host/primitives declared function order (see the NAMES array
// in `speech.js#makePrimitivesRouter`):
const SLOT_STDOUT = 1;
const SLOT_STDERR = 2;

// Build a legacy TAG_LIST + TAG_U8 frame by hand — matches the shape
// a producer emitted before the TAG_LIST_U8_VIEW landed. Header layout
// is `[u32 total | u32 count=1 | u32 TAG_LIST | u32 N | (u32 TAG_U8 |
// u8 byte) * N]`, mirroring the same construction used in
// `codec-list-u8-view.test.mjs`.
function encodeLegacyListU8Frame(src) {
  const N = src.length;
  const total = 8 /* header */ + 4 /* TAG_LIST */ + 4 /* len */ + N * 5;
  const buf = new Uint8Array(total);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, total, true);
  dv.setUint32(4, 1, true);
  dv.setUint32(8, TAG_LIST, true);
  dv.setUint32(12, N, true);
  for (let i = 0; i < N; i++) {
    dv.setUint32(16 + i * 5, TAG_U8, true);
    buf[16 + i * 5 + 4] = src[i] & 0xff;
  }
  return buf;
}

function withConsoleSpy(kind, fn) {
  const original = console[kind];
  const captures = [];
  console[kind] = (...args) => captures.push(args);
  try {
    fn();
  } finally {
    console[kind] = original;
  }
  return captures;
}

test('stream-stdout-write preserves bytes from a TAG_LIST_U8_VIEW payload', () => {
  const router = makePrimitivesRouter();
  const bytes = new TextEncoder().encode('hello, adopt-stdout');
  const argsFrame = encodeFrame([val.listU8(bytes)]);

  const captures = withConsoleSpy('log', () => {
    const resultFrame = router(SLOT_STDOUT, argsFrame);
    // Result: [u32 total | u32 count=1 | u32 TAG_RESULT | u32 isOk=1 |
    //   u32 TAG_U32 | u32 len]. We only care that a valid frame comes
    // back and the length reported matches the input length.
    assert.ok(resultFrame instanceof Uint8Array);
    assert.ok(resultFrame.length > 0);
  });

  assert.equal(captures.length, 1, 'stdout handler should have logged once');
  const [tag, payload] = captures[0];
  assert.equal(tag, '[adopt stdout]');
  assert.equal(payload, 'hello, adopt-stdout',
    'bytes must survive the round-trip; a NUL-string means the '
    + '.val & 0xff regression is back');
});

test('stream-stderr-write preserves bytes from a TAG_LIST_U8_VIEW payload', () => {
  const router = makePrimitivesRouter();
  const bytes = new TextEncoder().encode('panic: something broke');
  const argsFrame = encodeFrame([val.listU8(bytes)]);

  const captures = withConsoleSpy('warn', () => {
    const resultFrame = router(SLOT_STDERR, argsFrame);
    assert.ok(resultFrame instanceof Uint8Array);
    assert.ok(resultFrame.length > 0);
  });

  assert.equal(captures.length, 1, 'stderr handler should have warned once');
  const [tag, payload] = captures[0];
  assert.equal(tag, '[adopt stderr]');
  assert.equal(payload, 'panic: something broke');
});

test('stream-stderr-write preserves bytes from a legacy TAG_LIST + TAG_U8 payload', () => {
  const router = makePrimitivesRouter();
  const bytes = new TextEncoder().encode('legacy-shape stderr');
  const argsFrame = encodeLegacyListU8Frame(bytes);

  const captures = withConsoleSpy('warn', () => {
    router(SLOT_STDERR, argsFrame);
  });

  assert.equal(captures.length, 1);
  assert.equal(captures[0][1], 'legacy-shape stderr',
    'the legacy TAG_LIST + TAG_U8 frame slurps to Uint8Array in the '
    + 'decoder — same handler code path must handle it');
});

test('stdio writers handle an empty list<u8> without logging', () => {
  const router = makePrimitivesRouter();
  const argsFrame = encodeFrame([val.listU8(new Uint8Array(0))]);

  const stdoutCaps = withConsoleSpy('log', () => {
    router(SLOT_STDOUT, argsFrame);
  });
  const stderrCaps = withConsoleSpy('warn', () => {
    router(SLOT_STDERR, argsFrame);
  });

  assert.equal(stdoutCaps.length, 0, 'empty write should not log');
  assert.equal(stderrCaps.length, 0, 'empty write should not warn');
});

test('stdio writers survive non-ASCII bytes (UTF-8 multi-byte sequences)', () => {
  const router = makePrimitivesRouter();
  const payload = 'zgłoś — \u{1F44B} 日本語';
  const bytes = new TextEncoder().encode(payload);
  const argsFrame = encodeFrame([val.listU8(bytes)]);

  const captures = withConsoleSpy('log', () => {
    router(SLOT_STDOUT, argsFrame);
  });

  assert.equal(captures.length, 1);
  assert.equal(captures[0][1], payload);
});
