// src/http-protocol.ts
var CTRL_SIGNAL = 0;
var CTRL_STATUS = 1;
var CTRL_ERR_CODE = 2;
var CTRL_NUM_HEADERS = 3;
var CTRL_HEADERS_LEN = 4;
var CTRL_BODY_LEN = 5;
var CTRL_ERR_MSG_LEN = 6;
var CTRL_RESERVED = 7;
var CTRL_SLOTS = 8;
var DATA_OFFSET = CTRL_SLOTS * 4;
var SIGNAL_PENDING = 0;
var SIGNAL_READY = 1;
var ERR_OK = 0;
var ERR_TIMEOUT = 1;
var ERR_NETWORK = 2;
var ERR_INVALID_ARG = 3;
var ERR_TOO_LARGE = 4;
var ERR_UNSUPPORTED = 5;
var ERR_OTHER = 99;
var DEFAULT_BUFFER_BYTES = 4 * 1024 * 1024;
var MIN_BUFFER_BYTES = DATA_OFFSET + 64;
function isHttpFetchRequestMessage(msg) {
  return typeof msg === "object" && msg !== null && msg.__wasmosHttp === "fetch";
}
var _enc = new TextEncoder();
var _dec = new TextDecoder();
function encodeResponseSuccess(sab, status, headers, body) {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
  let headersLen = 0;
  const encodedNames = new Array(headers.length);
  for (let i = 0; i < headers.length; i++) {
    const [name, value] = headers[i];
    const encName = _enc.encode(name);
    encodedNames[i] = encName;
    headersLen += 4 + encName.length + 4 + value.length;
  }
  const totalDataLen = headersLen + body.length;
  if (DATA_OFFSET + totalDataLen > sab.byteLength) {
    writeErrorInto(
      sab,
      ERR_TOO_LARGE,
      `wasmos:host/http: response too large (${totalDataLen} bytes payload) for shared buffer (${sab.byteLength} bytes total). Increase the client's bufferBytes option or shrink the response.`
    );
    return false;
  }
  const data = new Uint8Array(sab, DATA_OFFSET, totalDataLen);
  const view = new DataView(sab, DATA_OFFSET, totalDataLen);
  let off = 0;
  for (let i = 0; i < headers.length; i++) {
    const [, value] = headers[i];
    const name = encodedNames[i];
    view.setUint32(off, name.length, true);
    off += 4;
    data.set(name, off);
    off += name.length;
    view.setUint32(off, value.length, true);
    off += 4;
    data.set(value, off);
    off += value.length;
  }
  data.set(body, off);
  ctrl[CTRL_STATUS] = status & 65535;
  ctrl[CTRL_ERR_CODE] = ERR_OK;
  ctrl[CTRL_NUM_HEADERS] = headers.length;
  ctrl[CTRL_HEADERS_LEN] = headersLen;
  ctrl[CTRL_BODY_LEN] = body.length;
  ctrl[CTRL_ERR_MSG_LEN] = 0;
  return true;
}
function writeErrorInto(sab, errCode, message) {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
  const encoded = _enc.encode(message);
  const maxLen = sab.byteLength - DATA_OFFSET;
  const finalLen = Math.min(encoded.length, maxLen);
  new Uint8Array(sab, DATA_OFFSET, finalLen).set(encoded.subarray(0, finalLen));
  ctrl[CTRL_STATUS] = 0;
  ctrl[CTRL_ERR_CODE] = errCode;
  ctrl[CTRL_NUM_HEADERS] = 0;
  ctrl[CTRL_HEADERS_LEN] = 0;
  ctrl[CTRL_BODY_LEN] = 0;
  ctrl[CTRL_ERR_MSG_LEN] = finalLen;
}
function decodeResponse(sab) {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
  const errCode = ctrl[CTRL_ERR_CODE];
  if (errCode !== ERR_OK) {
    const msgLen = ctrl[CTRL_ERR_MSG_LEN];
    const msg = msgLen > 0 ? _dec.decode(new Uint8Array(sab, DATA_OFFSET, msgLen)) : `wasmos:host/http: error code ${errCode}`;
    throw new Error(msg);
  }
  const status = ctrl[CTRL_STATUS] & 65535;
  const numHeaders = ctrl[CTRL_NUM_HEADERS];
  const headersLen = ctrl[CTRL_HEADERS_LEN];
  const bodyLen = ctrl[CTRL_BODY_LEN];
  const data = new Uint8Array(sab, DATA_OFFSET, headersLen + bodyLen);
  const view = new DataView(sab, DATA_OFFSET, headersLen + bodyLen);
  const headers = new Array(numHeaders);
  let off = 0;
  for (let i = 0; i < numHeaders; i++) {
    const nameLen = view.getUint32(off, true);
    off += 4;
    const name = _dec.decode(data.subarray(off, off + nameLen));
    off += nameLen;
    const valueLen = view.getUint32(off, true);
    off += 4;
    const value = new Uint8Array(valueLen);
    value.set(data.subarray(off, off + valueLen));
    off += valueLen;
    headers[i] = [name, value];
  }
  const body = new Uint8Array(bodyLen);
  body.set(data.subarray(headersLen, headersLen + bodyLen));
  return { status, headers, body };
}

export {
  CTRL_SIGNAL,
  CTRL_STATUS,
  CTRL_ERR_CODE,
  CTRL_NUM_HEADERS,
  CTRL_HEADERS_LEN,
  CTRL_BODY_LEN,
  CTRL_ERR_MSG_LEN,
  CTRL_RESERVED,
  CTRL_SLOTS,
  DATA_OFFSET,
  SIGNAL_PENDING,
  SIGNAL_READY,
  ERR_OK,
  ERR_TIMEOUT,
  ERR_NETWORK,
  ERR_INVALID_ARG,
  ERR_TOO_LARGE,
  ERR_UNSUPPORTED,
  ERR_OTHER,
  DEFAULT_BUFFER_BYTES,
  MIN_BUFFER_BYTES,
  isHttpFetchRequestMessage,
  encodeResponseSuccess,
  writeErrorInto,
  decodeResponse
};
//# sourceMappingURL=chunk-O4MOUNIT.js.map