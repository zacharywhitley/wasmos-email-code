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

// src/websocket-protocol.ts
var WS_CTRL_SIGNAL = 0;
var WS_CTRL_ERR_CODE = 1;
var WS_CTRL_RES_1 = 2;
var WS_CTRL_RES_2 = 3;
var WS_CTRL_RESERVED_A = 4;
var WS_CTRL_RESERVED_B = 5;
var WS_CTRL_ERR_MSG_LEN = 6;
var WS_CTRL_RESERVED_C = 7;
var WS_CTRL_SLOTS = 8;
var WS_DATA_OFFSET = WS_CTRL_SLOTS * 4;
var WS_SIGNAL_PENDING = 0;
var WS_SIGNAL_READY = 1;
var WS_FRAME_TEXT = 0;
var WS_FRAME_BINARY = 1;
var WS_ERR_OK = 0;
var WS_ERR_TIMEOUT = 1;
var WS_ERR_NETWORK = 2;
var WS_ERR_INVALID_ARG = 3;
var WS_ERR_TOO_LARGE = 4;
var WS_ERR_UNSUPPORTED = 5;
var WS_ERR_CLOSED = 6;
var WS_ERR_OTHER = 99;
var WS_DEFAULT_BUFFER_BYTES = 4 * 1024 * 1024;
var WS_MIN_BUFFER_BYTES = WS_DATA_OFFSET + 64;
function isWsRequestMessage(msg) {
  if (typeof msg !== "object" || msg === null) return false;
  const tag = msg.__wasmosWs;
  return tag === "open" || tag === "send" || tag === "recv" || tag === "close";
}
var _enc2 = new TextEncoder();
var _dec2 = new TextDecoder();
function encodeOpenSuccess(sab, connId) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  ctrl[WS_CTRL_ERR_CODE] = WS_ERR_OK;
  ctrl[WS_CTRL_RES_1] = connId | 0;
  ctrl[WS_CTRL_RES_2] = 0;
  ctrl[WS_CTRL_ERR_MSG_LEN] = 0;
  return true;
}
function encodeVoidSuccess(sab) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  ctrl[WS_CTRL_ERR_CODE] = WS_ERR_OK;
  ctrl[WS_CTRL_RES_1] = 0;
  ctrl[WS_CTRL_RES_2] = 0;
  ctrl[WS_CTRL_ERR_MSG_LEN] = 0;
  return true;
}
function encodeRecvSuccess(sab, frame) {
  const payload = frame.tag === "text" ? _enc2.encode(frame.val) : frame.val;
  if (WS_DATA_OFFSET + payload.length > sab.byteLength) {
    writeWsErrorInto(
      sab,
      WS_ERR_TOO_LARGE,
      `wasmos:host/websocket: recv frame too large (${payload.length} bytes) for shared buffer (${sab.byteLength} bytes total). Increase the client's bufferBytes option.`
    );
    return false;
  }
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  new Uint8Array(sab, WS_DATA_OFFSET, payload.length).set(payload);
  ctrl[WS_CTRL_ERR_CODE] = WS_ERR_OK;
  ctrl[WS_CTRL_RES_1] = frame.tag === "text" ? WS_FRAME_TEXT : WS_FRAME_BINARY;
  ctrl[WS_CTRL_RES_2] = payload.length;
  ctrl[WS_CTRL_ERR_MSG_LEN] = 0;
  return true;
}
function writeWsErrorInto(sab, errCode, message) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  const encoded = _enc2.encode(message);
  const maxLen = sab.byteLength - WS_DATA_OFFSET;
  const finalLen = Math.min(encoded.length, maxLen);
  new Uint8Array(sab, WS_DATA_OFFSET, finalLen).set(encoded.subarray(0, finalLen));
  ctrl[WS_CTRL_ERR_CODE] = errCode;
  ctrl[WS_CTRL_RES_1] = 0;
  ctrl[WS_CTRL_RES_2] = 0;
  ctrl[WS_CTRL_ERR_MSG_LEN] = finalLen;
}
function decodeOpenResponse(sab) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  const errCode = ctrl[WS_CTRL_ERR_CODE];
  if (errCode !== WS_ERR_OK) throw decodeErrorFrom(sab, errCode);
  return ctrl[WS_CTRL_RES_1] >>> 0;
}
function decodeVoidResponse(sab) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  const errCode = ctrl[WS_CTRL_ERR_CODE];
  if (errCode !== WS_ERR_OK) throw decodeErrorFrom(sab, errCode);
}
function decodeRecvResponse(sab) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  const errCode = ctrl[WS_CTRL_ERR_CODE];
  if (errCode !== WS_ERR_OK) throw decodeErrorFrom(sab, errCode);
  const kind = ctrl[WS_CTRL_RES_1];
  const len = ctrl[WS_CTRL_RES_2];
  const bytes = new Uint8Array(len);
  bytes.set(new Uint8Array(sab, WS_DATA_OFFSET, len));
  if (kind === WS_FRAME_TEXT) {
    return { tag: "text", val: _dec2.decode(bytes) };
  }
  return { tag: "binary", val: bytes };
}
function decodeErrorFrom(sab, errCode) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  const msgLen = ctrl[WS_CTRL_ERR_MSG_LEN];
  const msg = msgLen > 0 ? _dec2.decode(new Uint8Array(sab, WS_DATA_OFFSET, msgLen)) : `wasmos:host/websocket: error code ${errCode}`;
  return new Error(msg);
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
  decodeResponse,
  WS_CTRL_SIGNAL,
  WS_CTRL_ERR_CODE,
  WS_CTRL_RES_1,
  WS_CTRL_RES_2,
  WS_CTRL_RESERVED_A,
  WS_CTRL_RESERVED_B,
  WS_CTRL_ERR_MSG_LEN,
  WS_CTRL_RESERVED_C,
  WS_CTRL_SLOTS,
  WS_DATA_OFFSET,
  WS_SIGNAL_PENDING,
  WS_SIGNAL_READY,
  WS_FRAME_TEXT,
  WS_FRAME_BINARY,
  WS_ERR_OK,
  WS_ERR_TIMEOUT,
  WS_ERR_NETWORK,
  WS_ERR_INVALID_ARG,
  WS_ERR_TOO_LARGE,
  WS_ERR_UNSUPPORTED,
  WS_ERR_CLOSED,
  WS_ERR_OTHER,
  WS_DEFAULT_BUFFER_BYTES,
  WS_MIN_BUFFER_BYTES,
  isWsRequestMessage,
  encodeOpenSuccess,
  encodeVoidSuccess,
  encodeRecvSuccess,
  writeWsErrorInto,
  decodeOpenResponse,
  decodeVoidResponse,
  decodeRecvResponse
};
//# sourceMappingURL=chunk-LAT5ZY6A.js.map