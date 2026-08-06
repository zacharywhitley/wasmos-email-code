// base64url helpers for WebAuthn ceremony JSON. The `passkey-server`
// crate wraps `webauthn-rs`'s `RegisterPublicKeyCredential` /
// `PublicKeyCredential` types (see passkey-server/src/router.rs).
// Those serialize `ArrayBuffer` fields as base64url strings on the
// wire; the browser hands us the raw `ArrayBuffer`s from
// `navigator.credentials.{create,get}`. This module owns the
// conversion — every one of the four ArrayBuffer fields the ceremony
// touches (id, rawId, clientDataJSON, attestationObject,
// authenticatorData, signature, userHandle) rides through here.
//
// Why we hand-roll rather than use `webauthn-json`: the passkey-server
// wire shape is fully specified by webauthn-rs's `serde` derives; no
// third-party normalization is needed. Keeping the encoder inline
// means one fewer runtime dep for a browser package that aims to stay
// small.

/**
 * Encode raw bytes as base64url (RFC 4648 §5). No padding.
 * Accepts `ArrayBuffer` or an `ArrayBufferView` — the two shapes
 * `navigator.credentials.get()` returns depending on which field
 * you're reading.
 */
export function base64urlEncode(input: ArrayBuffer | ArrayBufferView): string {
  const bytes =
    input instanceof ArrayBuffer
      ? new Uint8Array(input)
      : new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  let bin = "";
  for (let i = 0; i < bytes.length; i++) {
    // At each index Uint8Array yields a number; the guard is for
    // strict noUncheckedIndexedAccess only.
    const b = bytes[i];
    if (b !== undefined) {
      bin += String.fromCharCode(b);
    }
  }
  // btoa produces standard base64 with padding; strip padding and
  // swap the two variant chars.
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/**
 * Decode a base64url string back to raw bytes. Used to lift server-
 * issued challenge blobs into the `ArrayBuffer` shape
 * `navigator.credentials.{create,get}` requires.
 *
 * Rejects strings containing a padding `=`, standard base64 `+`/`/`
 * chars, or any non-base64-alphabet char — the passkey-server side
 * is authoritative on the wire format and any drift is a bug worth
 * surfacing early.
 */
export function base64urlDecode(s: string): ArrayBuffer {
  if (/[^A-Za-z0-9_-]/.test(s)) {
    throw new Error(
      `base64urlDecode: input contains non-base64url chars: ${JSON.stringify(s.slice(0, 32))}${s.length > 32 ? "..." : ""}`,
    );
  }
  const padded = s
    .replace(/-/g, "+")
    .replace(/_/g, "/")
    // Restore the RFC 4648 padding atob wants.
    .padEnd(s.length + ((4 - (s.length % 4)) % 4), "=");
  const bin = atob(padded);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out.buffer;
}

/**
 * Walk a WebAuthn challenge JSON blob returned by
 * `/register/begin` or `/assert/begin`, replacing every
 * base64url-encoded `ArrayBuffer` field with its decoded `ArrayBuffer`
 * counterpart. The set of paths is the WebAuthn spec's list —
 * `challenge`, credential id lists, and (for registration)
 * `user.id`.
 *
 * The function walks the tree by known paths rather than a generic
 * "decode every base64url-looking string" heuristic, because the RP
 * name / display name fields ARE plain strings that COULD look like
 * base64url and we do not want to accidentally corrupt them.
 */
export function decodeChallenge<T extends object>(challenge: T): T {
  // Shallow copy at each level so the caller's blob stays immutable.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any -- WebAuthn shape is deliberately loose.
  const c: any = structuredClone(challenge);
  const pk = c.publicKey ?? c;
  if (typeof pk.challenge === "string") {
    pk.challenge = base64urlDecode(pk.challenge);
  }
  if (pk.user && typeof pk.user.id === "string") {
    pk.user.id = base64urlDecode(pk.user.id);
  }
  const allowOrExclude = pk.allowCredentials ?? pk.excludeCredentials;
  if (Array.isArray(allowOrExclude)) {
    for (const cred of allowOrExclude) {
      if (cred && typeof cred.id === "string") {
        cred.id = base64urlDecode(cred.id);
      }
    }
  }
  return c;
}

/**
 * Encode a `PublicKeyCredential` — the object
 * `navigator.credentials.{create,get}` returns — into the JSON shape
 * `passkey-server` deserializes on `/register/finish` and
 * `/assert/finish`. Every `ArrayBuffer` field becomes a base64url
 * string; everything else passes through.
 */
export function encodeCredential(cred: PublicKeyCredential): unknown {
  const resp = cred.response;
  const base = {
    id: cred.id,
    rawId: base64urlEncode(cred.rawId),
    type: cred.type,
    // Optional but included when the browser surfaces it — matches
    // webauthn-rs's `extensions` on the wire.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any -- getClientExtensionResults may or may not exist across UAs.
    extensions: (cred as any).getClientExtensionResults?.() ?? {},
  };
  if (isAttestationResponse(resp)) {
    return {
      ...base,
      response: {
        attestationObject: base64urlEncode(resp.attestationObject),
        clientDataJSON: base64urlEncode(resp.clientDataJSON),
      },
    };
  }
  if (isAssertionResponse(resp)) {
    return {
      ...base,
      response: {
        authenticatorData: base64urlEncode(resp.authenticatorData),
        clientDataJSON: base64urlEncode(resp.clientDataJSON),
        signature: base64urlEncode(resp.signature),
        userHandle:
          resp.userHandle === null ? null : base64urlEncode(resp.userHandle),
      },
    };
  }
  throw new Error("encodeCredential: unrecognised response shape");
}

function isAttestationResponse(
  r: AuthenticatorResponse,
): r is AuthenticatorAttestationResponse {
  return "attestationObject" in r;
}

function isAssertionResponse(
  r: AuthenticatorResponse,
): r is AuthenticatorAssertionResponse {
  return "signature" in r;
}
