// End-to-end regression test for the wasi:http + wasi:io adopt-lane
// routers. Drives the exact call sequence a wasm guest emits when
// cognition-model-component (from xet-wasm) resolves a cache-miss
// through HuggingfaceOrigin:
//
//   fields.new -> outgoing-request.new(fields) -> 4 setters ->
//   outgoing-handler.handle(req) -> future.get ->
//   incoming-response.{status, consume} -> incoming-body.stream ->
//   input-stream.blocking-read loop (until stream-error::closed)
//
// XMLHttpRequest is stubbed with a fetch-backed shim that mimics the
// browser's sync-XHR + `overrideMimeType('charset=x-user-defined')`
// binary-safe path. The response bytes must round-trip byte-identical
// through the codec — this test guards two prior bugs:
//
//   1) The setter option<T> unwrap — the initial version treated
//      `args[1].val` as the payload when it's actually the wrapping
//      ComponentValue whose `.val` is the raw payload. That corrupted
//      URLs into "https://[object Object][object Object]" but the
//      sync-XHR stub silently succeeded because the URL was ignored.
//   2) The overrideMimeType charset-x-user-defined byte recovery via
//      `code & 0xff` — binary payloads must survive the round-trip
//      without UTF-8 mangling.
//
// The fixture is a real HuggingFace endpoint whose sha256 is known
// (sentence-transformers/all-MiniLM-L6-v2 config.json, 612 B). The
// test guarantees network reachability + CORS is already satisfied
// on that URL (see the browser panel at
// `web/public/runtime/cognition-store-demo.html`).

import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';

const HTTP_URL = new URL('../src/runtime/wasi-http-impl.js', import.meta.url);
const IO_URL = new URL('../src/runtime/wasi-io-impl.js', import.meta.url);
const CODEC_URL = new URL('../src/runtime/codec.js', import.meta.url);

const { makeHttpTypesRouter, makeHttpOutgoingHandlerRouter } = await import(HTTP_URL);
const { makeWasiIoStreamsRouter } = await import(IO_URL);
const { val, encodeFrame, decodeFrame } = await import(CODEC_URL);

// Router-slot indices (matches the reduced-set wire order the composed
// cognition-model-component emits; see HTTP_TYPES_NAMES in the impl).
const T = {
  fieldsCtor: 0, reqCtor: 1,
  setMethod: 2, setPathQ: 3, setScheme: 4, setAuth: 5,
  respStatus: 6, respConsume: 7,
  bodyStream: 8, futureSubscribe: 9, futureGet: 10,
};
const S = { read: 0, blockingRead: 1, subscribe: 2 };

const HF_URL = 'https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/main/config.json';
const HF_HOST = 'huggingface.co';
const HF_PATH = '/sentence-transformers/all-MiniLM-L6-v2/resolve/main/config.json';
const HF_SHA256 = '953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41';
const HF_SIZE = 612;

// Fetch fixture bytes once — real HTTP so the CORS + reachability
// assertion holds. Timeout tolerant of slow networks.
async function fetchFixture() {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 15_000);
  try {
    const resp = await fetch(HF_URL, { signal: controller.signal });
    if (!resp.ok) throw new Error(`HF returned ${resp.status}`);
    return new Uint8Array(await resp.arrayBuffer());
  } finally {
    clearTimeout(timeout);
  }
}

function installSyncXhrShim(fixtureBytes, capture) {
  globalThis.XMLHttpRequest = class {
    open(method, url) {
      this._method = method;
      capture.url = url;
      capture.method = method;
    }
    overrideMimeType(m) { capture.mime = m; }
    send() {
      this.status = 200;
      // Mirror the browser's overrideMimeType('charset=x-user-defined')
      // path: each byte in the low 8 bits of a UTF-16 code unit.
      let s = '';
      for (let i = 0; i < fixtureBytes.length; i++) {
        s += String.fromCharCode(fixtureBytes[i]);
      }
      this.responseText = s;
    }
  };
}

// Convenience wrapper — encode a call arg list, route through, decode.
function call(router, funcIdx, args) {
  return decodeFrame(router(funcIdx, encodeFrame(args)));
}

test('wasi:http + wasi:io router round-trip', async (t) => {
  let fixture;
  try {
    fixture = await fetchFixture();
  } catch (e) {
    t.skip(`network unavailable: ${e.message}`);
    return;
  }
  assert.equal(fixture.length, HF_SIZE, 'HF fixture size drifted');
  const fixtureHex = crypto.createHash('sha256').update(fixture).digest('hex');
  assert.equal(fixtureHex, HF_SHA256, 'HF fixture sha256 drifted — bump the test constant');

  const capture = {};
  installSyncXhrShim(fixture, capture);

  const types = makeHttpTypesRouter();
  const outgoing = makeHttpOutgoingHandlerRouter();
  const streams = makeWasiIoStreamsRouter();

  // Build request
  const fieldsH = call(types, T.fieldsCtor, [])[0].val;
  assert.equal(typeof fieldsH, 'number');
  const reqH = call(types, T.reqCtor, [val.own(fieldsH)])[0].val;

  call(types, T.setMethod, [val.own(reqH), val.variant('get', 0, null)]);
  call(types, T.setScheme, [val.own(reqH), val.some(val.variant('https', 1, null))]);
  call(types, T.setAuth, [val.own(reqH), val.some(val.string(HF_HOST))]);
  call(types, T.setPathQ, [val.own(reqH), val.some(val.string(HF_PATH))]);

  // Fire handle() — sync XHR shim captures the URL for verification
  const handleR = call(outgoing, 0, [val.own(reqH)]);
  assert.equal(handleR[0].val.isOk, true, 'handle() returned error');

  // ── Guard #1: URL construction ────────────────────────────────
  assert.equal(capture.url, HF_URL,
    'URL corruption — the option<T> unwrap regressed');
  assert.equal(capture.mime, 'text/plain; charset=x-user-defined',
    'overrideMimeType missing — binary path will corrupt bytes');

  // Drive the response side
  const futureH = handleR[0].val.payload.val;
  const futureR = call(types, T.futureGet, [val.own(futureH)]);
  assert.notEqual(futureR[0].val, null, 'future.get returned none');

  // Some(Ok(Ok(handle))) — dig through the three wrappers
  const respH = futureR[0].val.val.payload.val.payload.val;

  const statusR = call(types, T.respStatus, [val.own(respH)]);
  assert.equal(statusR[0].val, 200);

  const bodyH = call(types, T.respConsume, [val.own(respH)])[0].val.payload.val;
  const streamH = call(types, T.bodyStream, [val.own(bodyH)])[0].val.payload.val;

  // ── Guard #2: byte-identical drain ────────────────────────────
  const chunks = [];
  let total = 0;
  for (;;) {
    const readR = call(streams, S.blockingRead,
      [val.own(streamH), val.u64(65536n)]);
    const res = readR[0].val;
    if (!res.isOk) break;
    const c = res.payload.val;
    assert.ok(c instanceof Uint8Array, `chunk shape ${typeof c}`);
    if (c.length === 0) break;
    chunks.push(c);
    total += c.length;
  }
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) { out.set(c, off); off += c.length; }
  assert.equal(total, HF_SIZE);

  const gotHex = crypto.createHash('sha256').update(out).digest('hex');
  assert.equal(gotHex, HF_SHA256,
    'byte-recovery is lossy — overrideMimeType charset path regressed');
});
