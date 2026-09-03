// wasi:http/types + wasi:io/{streams,error} host implementations
// wired to what `wasmos-app-axum.wasm` (built with wstd + axum)
// actually calls.
//
// Compared to the earlier M1 http-core cut, the axum lane exercises
// the request body path (IncomingBody / InputStream) and the response
// finalizer (FutureTrailers), and it reads Fields.entries() on the way
// out. It also uses the async OutputStream shape (subscribe / splice /
// write / check-write) instead of the M1 fast path
// `blocking-write-and-flush`. All of that lives in this file so
// bindings-axum can dispatch through a single object per interface.

import { Pollable } from "./wasi-io.mjs";

const utf8Decoder = new TextDecoder();
const utf8Encoder = new TextEncoder();

// -------------------- Fields ---------------------------------------
export class Fields {
  constructor() {
    this._entries = [];
  }

  static fromList(entries) {
    const f = new Fields();
    for (const [k, v] of entries) f.append(k, v);
    return f;
  }

  append(name, value) {
    this._entries.push([String(name).toLowerCase(), toBytes(value)]);
    return { tag: "ok" };
  }

  entries() {
    // wit-js-bindgen calls this and lowers list<tuple<string, list<u8>>>,
    // so shape needs to be [[name, bytes], ...].
    return this._entries.map(([k, v]) => [k, v]);
  }
}

// -------------------- IncomingRequest ------------------------------
export class IncomingRequest {
  constructor({ method, pathWithQuery, scheme, authority, headers, body }) {
    this._method = method; // { tag, val? }
    this._pathWithQuery = pathWithQuery; // string | undefined
    this._scheme = scheme; // { tag, val? } | undefined
    this._authority = authority; // string | undefined
    this._headers = headers; // Fields
    this._body = body || new Uint8Array(); // Uint8Array
    this._consumed = false;
  }

  method() {
    return this._method;
  }
  pathWithQuery() {
    return this._pathWithQuery;
  }
  scheme() {
    return this._scheme;
  }
  authority() {
    return this._authority;
  }
  headers() {
    return this._headers;
  }
  consume() {
    if (this._consumed) return { tag: "err" };
    this._consumed = true;
    return { tag: "ok", val: new IncomingBody(this._body) };
  }
}

// -------------------- IncomingBody / FutureTrailers ----------------
export class IncomingBody {
  constructor(bytes) {
    this._bytes = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes || []);
    this._streamTaken = false;
  }

  stream() {
    if (this._streamTaken) return { tag: "err" };
    this._streamTaken = true;
    return { tag: "ok", val: new InputStream(this._bytes) };
  }

  static finish(body) {
    // WIT: `finish: static func(this: incoming-body) -> future-trailers`.
    // A JS host has no separate trailer channel; hand back a ready
    // FutureTrailers whose payload is None.
    body._finished = true;
    return new FutureTrailers();
  }
}

export class FutureTrailers {
  constructor() {
    this._taken = false;
  }

  subscribe() {
    return new Pollable();
  }

  // Return shape (WIT):
  //   option<result<result<option<trailers>, error-code>, ()>>
  // - None                                 : not yet ready
  // - Some(Err(()))                        : already consumed
  // - Some(Ok(Ok(None)))                   : ready, no trailers
  get() {
    if (this._taken) return { tag: "err" };
    this._taken = true;
    return {
      tag: "ok",
      val: { tag: "ok", val: undefined },
    };
  }
}

// -------------------- InputStream ----------------------------------
export class InputStream {
  constructor(bytes) {
    this._bytes = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes || []);
    this._pos = 0;
  }

  read(len) {
    // len is a BigInt from the ABI.
    const remaining = this._bytes.length - this._pos;
    if (remaining <= 0) {
      // WASI semantics: reading from a closed stream returns
      // `stream-error::closed`. wstd interprets that as EOF.
      return { tag: "err", val: { tag: "closed" } };
    }
    const want = Math.min(Number(len), remaining);
    const chunk = this._bytes.subarray(this._pos, this._pos + want);
    this._pos += want;
    return { tag: "ok", val: chunk };
  }

  blockingRead(len) {
    return this.read(len);
  }

  skip(len) {
    const remaining = this._bytes.length - this._pos;
    if (remaining <= 0) return { tag: "err", val: { tag: "closed" } };
    const skipped = Math.min(Number(len), remaining);
    this._pos += skipped;
    return { tag: "ok", val: BigInt(skipped) };
  }

  subscribe() {
    return new Pollable();
  }
}

// -------------------- OutgoingResponse -----------------------------
export class OutgoingResponse {
  constructor(headers) {
    this._status = 200;
    this._headers = headers instanceof Fields ? headers : new Fields();
    this._body = new OutgoingBody();
    this._bodyTaken = false;
  }

  setStatusCode(status) {
    this._status = status;
    return { tag: "ok" };
  }

  body() {
    if (this._bodyTaken) return { tag: "err" };
    this._bodyTaken = true;
    return { tag: "ok", val: this._body };
  }

  headers() {
    return this._headers;
  }
}

// -------------------- OutgoingBody ---------------------------------
export class OutgoingBody {
  constructor() {
    this._stream = new OutputStream();
    this._streamTaken = false;
    this._finished = false;
  }

  write() {
    if (this._streamTaken) return { tag: "err" };
    this._streamTaken = true;
    return { tag: "ok", val: this._stream };
  }

  // WIT: `finish: static func(this: outgoing-body, trailers: option<trailers>) -> result<_, error-code>`.
  static finish(body, _trailers) {
    body._finished = true;
    return { tag: "ok" };
  }

  bytes() {
    return this._stream.consume();
  }
}

// -------------------- ResponseOutparam -----------------------------
export class ResponseOutparam {
  constructor() {
    this._filled = false;
    this._response = null;
    this._error = null;
  }

  static set(outparam, result) {
    outparam._filled = true;
    if (result.tag === "ok") outparam._response = result.val;
    else outparam._error = result.val;
    return { tag: "ok" };
  }

  take() {
    if (!this._filled) return null;
    return { response: this._response, error: this._error };
  }
}

// -------------------- OutputStream ---------------------------------
// Async-shape OutputStream. wstd calls checkWrite → write → subscribe →
// poll → blockingFlush in a loop; because every Pollable we mint is
// always-ready and every write is in-memory, the loop unwinds in a
// single JS turn.
export class OutputStream {
  constructor() {
    this._chunks = [];
    this._closed = false;
    // Large chunk budget so wstd batches its writes.
    this._budget = 65536n;
  }

  checkWrite() {
    if (this._closed) return { tag: "err", val: { tag: "closed" } };
    return { tag: "ok", val: this._budget };
  }

  write(bytes) {
    if (this._closed) return { tag: "err", val: { tag: "closed" } };
    const buf = bytes instanceof Uint8Array ? new Uint8Array(bytes) : new Uint8Array(bytes || []);
    if (buf.length > 0) this._chunks.push(buf);
    return { tag: "ok" };
  }

  blockingWriteAndFlush(bytes) {
    // Retained for the M1 http-core path — that WIT uses this fast-path
    // helper. Axum-lane guests only touch the four-verb async shape.
    return this.write(bytes);
  }

  blockingFlush() {
    if (this._closed) return { tag: "err", val: { tag: "closed" } };
    return { tag: "ok" };
  }

  flush() {
    return this.blockingFlush();
  }

  splice(src, len) {
    if (this._closed) return { tag: "err", val: { tag: "closed" } };
    if (!src || typeof src.read !== "function") {
      return { tag: "err", val: { tag: "closed" } };
    }
    const r = src.read(len);
    if (r.tag === "err") return r;
    if (r.val.length > 0) this._chunks.push(new Uint8Array(r.val));
    return { tag: "ok", val: BigInt(r.val.length) };
  }

  subscribe() {
    return new Pollable();
  }

  consume() {
    let total = 0;
    for (const c of this._chunks) total += c.length;
    const out = new Uint8Array(total);
    let o = 0;
    for (const c of this._chunks) {
      out.set(c, o);
      o += c.length;
    }
    this._chunks = [];
    return out;
  }
}

// -------------------- IoError --------------------------------------
export class IoError {
  constructor(msg) {
    this._msg = msg || "io error";
  }
  toDebugString() {
    return this._msg;
  }
}

// -------------------- helpers for host-side reading ----------------
export function extractResponse(outparam) {
  const taken = outparam.take();
  if (!taken || !taken.response) return null;
  const r = taken.response;
  return {
    status: r._status,
    headers: r._headers._entries.map(([k, v]) => [k, v]),
    body: r._body.bytes(),
  };
}

export function decodeText(bytes) {
  return utf8Decoder.decode(bytes);
}

function toBytes(v) {
  if (v instanceof Uint8Array) return v;
  if (Array.isArray(v)) return new Uint8Array(v);
  return utf8Encoder.encode(String(v));
}
