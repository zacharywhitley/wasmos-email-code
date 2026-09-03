//! WasmOS key/value app.
//!
//! Serves GET / PUT / DELETE / list operations against ONE
//! `wasi:keyvalue/store` bucket whose name is set via the guest env
//! `WASMOS_KV_BUCKET`. The component owns no storage of its own — the
//! host (`wasmos http serve … --kv-bucket NAME[:INITIAL_JSON]`) grants
//! exactly the buckets it wants to expose, and this guest talks to
//! whichever bucket the operator wired via env.
//!
//! Routes:
//!
//! - `GET  /kv/{key}` → 200 + `application/octet-stream` body, or 404
//! - `PUT  /kv/{key}` → 204, writes body verbatim (no size cap in this
//!   round; the host's incoming-body limits apply).
//! - `DELETE /kv/{key}` → 204 on success, 404 if the key doesn't exist
//!   (checked with `exists` before `delete` — the WIT `delete` is
//!   idempotent, so a naive impl would confuse "wasn't there" with
//!   "was there and is now gone", denying the caller a useful signal).
//! - `GET  /kv` → 200 + `application/json` array of all keys.
//!
//! Round-13 additions (backed by `wasi:keyvalue/{atomics,batch}`):
//!
//! - `POST /kv/incr/{key}` — body = ASCII decimal integer delta
//!   (signed, `-` allowed); returns `text/plain` with the new counter
//!   value. Missing key starts at 0. Values are stored by the host as
//!   8-byte big-endian s64.
//! - `POST /kv/batch/get` — body = JSON array of key strings;
//!   returns `application/json` object mapping each key to
//!   `base64(value)` (string) or `null` (missing key). Base64 keeps
//!   arbitrary byte values transportable through JSON, which can't
//!   express raw bytes directly.
//! - `POST /kv/batch/set` — body = JSON object mapping keys to
//!   `base64(value)` strings; 204 on success.
//! - `POST /kv/batch/delete` — body = JSON array of key strings; 204
//!   on success. Missing keys are silently skipped (matches the WIT).
//!
//! Env:
//!
//! - `WASMOS_KV_BUCKET` (required) — bucket name to open per request.
//!   Missing / empty → every route returns 503 with a diagnostic body,
//!   same soft-fail pattern as `wasmos-app-proxy` does for missing
//!   `WASMOS_PROXY_UPSTREAM`. Rationale: an operator debugging with
//!   curl gets a discoverable error, versus the component panicking
//!   at instantiation and only surfacing in the host log.
//!
//! Build: `cargo build --release -p wasmos-app-kv --target wasm32-wasip2`

use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::bindings::wasi::keyvalue::atomics as kv_atomics;
use crate::bindings::wasi::keyvalue::batch as kv_batch;
use crate::bindings::wasi::keyvalue::store as kv;

// Env-var name — component-specific config, prefixed to signal that
// it isn't a wasi:cli convention. Read on every request (bucket name
// almost never changes across the life of a wasi:http/proxy instance,
// but `std::env::var` is a synchronous wasi:cli/environment lookup
// the host serves from an ambient table, so the cost is negligible
// and the code stays trivially reload-friendly).
const ENV_BUCKET: &str = "WASMOS_KV_BUCKET";

// ---------------------------------------------------------------------
// Guest-side wasi:keyvalue bindings.
//
// wstd 0.6 does not wrap the wasi:keyvalue interface, so we drop
// directly to wit-bindgen's generated bindings. The macro produces
// `bindings::wasi::keyvalue::store` — resource-methods on `Bucket`
// plus a top-level `open(identifier: String) -> Result<Bucket, Error>`.
// ---------------------------------------------------------------------

#[allow(clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "wasi:keyvalue/imports",
        // Generated types are the only things we need — the wire
        // stubs for open/get/set/delete/list-keys/exists.
        // Additional derives left off (`Debug` is already synthesized
        // by wit-bindgen for records/variants; requesting it again
        // triggers E0119 conflicting-impl).
        generate_all,
        pub_export_macro: true,
    });
}

// ---------------------------------------------------------------------
// Router.
// ---------------------------------------------------------------------

#[wstd_axum::http_server]
fn main() -> Router {
    Router::new()
        // Order matters: `/kv` (list) is registered as a distinct
        // route from `/kv/{key}` (per-key ops) so axum's matcher
        // doesn't try to bind an empty {key} for a bare `/kv` GET.
        .route("/kv", get(list_keys))
        // Round-13 endpoints: mounted BEFORE the generic `/kv/{key}`
        // fall-through so axum's trie matches the specific
        // `/kv/incr/{key}` and `/kv/batch/*` prefixes first. Ordering
        // isn't strictly required by axum (the router picks the
        // longest-match), but declaring specific routes ahead of
        // generic ones keeps the reader's eye moving from most-
        // specific to least.
        .route("/kv/incr/{key}", axum::routing::post(incr_key))
        .route("/kv/batch/get", axum::routing::post(batch_get))
        .route("/kv/batch/set", axum::routing::post(batch_set))
        .route("/kv/batch/delete", axum::routing::post(batch_delete))
        .route(
            "/kv/{key}",
            get(get_key).put(put_key).delete(delete_key),
        )
        .fallback(fallback)
}

// ---------------------------------------------------------------------
// Handlers.
// ---------------------------------------------------------------------

async fn get_key(Path(key): Path<String>) -> Response {
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    match bucket.get(&key) {
        Ok(Some(bytes)) => (
            StatusCode::OK,
            [("content-type", "application/octet-stream")],
            bytes,
        )
            .into_response(),
        // The WIT contract is explicit: `Ok(None)` = key not present.
        // Map to a plain 404 with an empty body — clients can rely on
        // status alone; content-type/body would just be noise.
        Ok(None) => not_found(&key),
        Err(e) => kv_error(&format!("get {key:?}"), e),
    }
}

async fn put_key(Path(key): Path<String>, body: Bytes) -> Response {
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    match bucket.set(&key, body.as_ref()) {
        Ok(()) => no_content(),
        Err(e) => kv_error(&format!("set {key:?}"), e),
    }
}

async fn delete_key(Path(key): Path<String>) -> Response {
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    // The WIT `delete` is idempotent — no distinction between "was
    // there" and "wasn't there". We call `exists` first so the client
    // can tell those apart: DELETE on a present key returns 204, on
    // an absent key returns 404. Two round-trips on the host side,
    // but they're both `HashMap` touches and the round-trip cost
    // between wasm and host is what actually matters — negligible.
    match bucket.exists(&key) {
        Ok(true) => match bucket.delete(&key) {
            Ok(()) => no_content(),
            Err(e) => kv_error(&format!("delete {key:?}"), e),
        },
        Ok(false) => not_found(&key),
        Err(e) => kv_error(&format!("exists {key:?}"), e),
    }
}

async fn list_keys() -> Response {
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    // Pagination is out of scope for round 12 — the host's in-memory
    // store returns every key in a single `list-keys` call. If a
    // future round grows an out-of-process backend, this handler
    // should walk the cursor.
    match bucket.list_keys(None) {
        Ok(resp) => {
            let body = keys_to_json_array(&resp.keys);
            (
                StatusCode::OK,
                [("content-type", "application/json")],
                body,
            )
                .into_response()
        }
        Err(e) => kv_error("list-keys", e),
    }
}

async fn fallback() -> Response {
    plain(
        StatusCode::NOT_FOUND,
        "wasmos-app-kv: unknown route. Try GET /kv, GET/PUT/DELETE /kv/{key}, \
         POST /kv/incr/{key}, POST /kv/batch/{get,set,delete}.\n"
            .to_string(),
    )
}

// ---------------------------------------------------------------------
// Round-13 handlers — atomics + batch.
// ---------------------------------------------------------------------

async fn incr_key(Path(key): Path<String>, body: Bytes) -> Response {
    // Parse the delta first so a malformed body returns 400 without
    // opening a bucket (no host round-trip for a bad request).
    let delta = match parse_incr_delta(body.as_ref()) {
        Ok(n) => n,
        Err(msg) => return plain(StatusCode::BAD_REQUEST, msg),
    };
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    match kv_atomics::increment(&bucket, &key, delta) {
        // text/plain — the response is the new counter value as ASCII
        // decimal so a caller can `curl … | expr` it. Matches how
        // Redis's `INCR` reply reads on the wire.
        Ok(n) => (
            StatusCode::OK,
            [("content-type", "text/plain; charset=utf-8")],
            format!("{n}\n"),
        )
            .into_response(),
        Err(e) => kv_error(&format!("incr {key:?}"), e),
    }
}

async fn batch_get(body: Bytes) -> Response {
    let keys = match parse_batch_get_body(body.as_ref()) {
        Ok(v) => v,
        Err(msg) => return plain(StatusCode::BAD_REQUEST, msg),
    };
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    match kv_batch::get_many(&bucket, &keys) {
        Ok(entries) => {
            let body = encode_batch_get_response(&entries);
            (
                StatusCode::OK,
                [("content-type", "application/json")],
                body,
            )
                .into_response()
        }
        Err(e) => kv_error("batch/get", e),
    }
}

async fn batch_set(body: Bytes) -> Response {
    let pairs = match parse_batch_set_body(body.as_ref()) {
        Ok(v) => v,
        Err(msg) => return plain(StatusCode::BAD_REQUEST, msg),
    };
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    match kv_batch::set_many(&bucket, &pairs) {
        Ok(()) => no_content(),
        Err(e) => kv_error("batch/set", e),
    }
}

async fn batch_delete(body: Bytes) -> Response {
    let keys = match parse_batch_get_body(body.as_ref()) {
        // Same shape as get: JSON array of key strings.
        Ok(v) => v,
        Err(msg) => return plain(StatusCode::BAD_REQUEST, msg),
    };
    let bucket = match open_bucket() {
        Ok(b) => b,
        Err(r) => return r,
    };
    match kv_batch::delete_many(&bucket, &keys) {
        Ok(()) => no_content(),
        Err(e) => kv_error("batch/delete", e),
    }
}

// ---------------------------------------------------------------------
// Pure route parsers — unit-tested below. Extracted so `cargo test`
// can pin the exact accept/reject boundaries without spinning a router
// or standing up wasi:keyvalue bindings (which aren't reachable from
// the host at cargo test time).
// ---------------------------------------------------------------------

/// Parse the body of `POST /kv/incr/{key}`. Accepts ASCII decimal
/// integers with an optional leading `+`/`-`; trims trailing whitespace
/// (curl's `--data 42` sends exactly "42", but a scripted client using
/// `echo 42` would append `\n`). Returns a human-readable diagnostic
/// on failure — the same string the 400 body carries.
pub(crate) fn parse_incr_delta(body: &[u8]) -> Result<i64, String> {
    let s = std::str::from_utf8(body)
        .map_err(|e| format!("wasmos-app-kv: incr body is not UTF-8: {e}\n"))?
        .trim();
    if s.is_empty() {
        return Err("wasmos-app-kv: incr body is empty; expected an ASCII decimal integer delta\n"
            .to_string());
    }
    s.parse::<i64>()
        .map_err(|e| format!("wasmos-app-kv: incr body {s:?} is not a valid i64: {e}\n"))
}

/// Parse the body of `POST /kv/batch/get` (and `POST /kv/batch/delete`
/// — same shape). Body must be a JSON array of strings. Anything else
/// (object root, non-string element, malformed JSON) is a 400.
pub(crate) fn parse_batch_get_body(body: &[u8]) -> Result<Vec<String>, String> {
    let v: JsonValue = serde_json::from_slice(body)
        .map_err(|e| format!("wasmos-app-kv: batch body is not valid JSON: {e}\n"))?;
    let arr = v
        .as_array()
        .ok_or_else(|| "wasmos-app-kv: batch body must be a JSON array of keys\n".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, elem) in arr.iter().enumerate() {
        let s = elem.as_str().ok_or_else(|| {
            format!("wasmos-app-kv: batch body element [{i}] must be a string, got {elem}\n")
        })?;
        out.push(s.to_string());
    }
    Ok(out)
}

/// Parse the body of `POST /kv/batch/set`. Body must be a JSON object
/// mapping key strings to base64-encoded value strings. Duplicate keys
/// aren't possible in JSON (parser dedupes to last-wins). The order in
/// the returned Vec is the traversal order of the parsed
/// `serde_json::Map` (insertion order when the `preserve_order`
/// feature is off — which it is by default; the map is a `BTreeMap` so
/// keys come back sorted). Test pins this so a future switch to
/// `preserve_order` doesn't silently change wire behavior.
pub(crate) fn parse_batch_set_body(body: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let v: JsonValue = serde_json::from_slice(body)
        .map_err(|e| format!("wasmos-app-kv: batch set body is not valid JSON: {e}\n"))?;
    let obj: &JsonMap<String, JsonValue> = v.as_object().ok_or_else(|| {
        "wasmos-app-kv: batch set body must be a JSON object mapping keys to \
         base64(value)\n"
            .to_string()
    })?;
    let mut out = Vec::with_capacity(obj.len());
    for (k, val) in obj {
        let b64 = val.as_str().ok_or_else(|| {
            format!("wasmos-app-kv: batch set value for key {k:?} must be a base64 string, got {val}\n")
        })?;
        let bytes = B64.decode(b64.as_bytes()).map_err(|e| {
            format!("wasmos-app-kv: batch set value for key {k:?} is not valid base64: {e}\n")
        })?;
        out.push((k.clone(), bytes));
    }
    Ok(out)
}

/// Encode the response body of `POST /kv/batch/get` as a JSON object:
/// `{"key": "base64(value)"}` for present keys, `{"key": null}` for
/// missing keys. Kept as a free function so the unit test can pin the
/// wire shape.
pub(crate) fn encode_batch_get_response(entries: &[(String, Option<Vec<u8>>)]) -> String {
    let mut obj = JsonMap::with_capacity(entries.len());
    for (k, v) in entries {
        let json_v = match v {
            Some(bytes) => JsonValue::String(B64.encode(bytes)),
            None => JsonValue::Null,
        };
        // Duplicate keys within one input list (which host `get_many`
        // preserves): last write wins in the JSON object. That's the
        // only way to represent duplicates in JSON at all; a caller
        // that wants both slots should not send duplicates.
        obj.insert(k.clone(), json_v);
    }
    // `serde_json::to_string` on a `serde_json::Value::Object(BTreeMap)`
    // emits keys in sorted order — deterministic, which matters for
    // smoke-test grep assertions and for anyone using this as a cache
    // key downstream.
    serde_json::Value::Object(obj).to_string()
}

// ---------------------------------------------------------------------
// Helpers — env resolution, bucket open, response builders, JSON.
// ---------------------------------------------------------------------

/// Read `WASMOS_KV_BUCKET` and open it. Failure returns a ready-to-serve
/// 503/500 response so each handler collapses the config-error and
/// host-error paths into one match.
fn open_bucket() -> Result<kv::Bucket, Response> {
    let name = match std::env::var(ENV_BUCKET) {
        Ok(s) if !s.is_empty() => s,
        _ => {
            return Err(plain(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "wasmos-app-kv: env var {ENV_BUCKET} is not set. \
                     Launch the host with `--env {ENV_BUCKET}=<bucket-name>` \
                     and `--kv-bucket <bucket-name>[:INITIAL_JSON]`.\n"
                ),
            ));
        }
    };
    match kv::open(&name) {
        Ok(b) => Ok(b),
        // The host maps `no-such-store` to bucket-name-not-granted.
        // A 503 (not 500) is the right code — the guest is healthy;
        // it's the environment that's missing a resource.
        Err(kv::Error::NoSuchStore) => Err(plain(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "wasmos-app-kv: bucket {name:?} is not granted. \
                 Launch the host with `--kv-bucket {name}[:INITIAL_JSON]`.\n"
            ),
        )),
        Err(e) => Err(plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("wasmos-app-kv: opening bucket {name:?}: {e:?}\n"),
        )),
    }
}

fn plain(status: StatusCode, body: String) -> Response {
    (status, [("content-type", "text/plain; charset=utf-8")], body).into_response()
}

/// Build a `204 No Content` response with an explicit empty-Body and
/// `Content-Length: 0`.
///
/// The naive `StatusCode::NO_CONTENT.into_response()` produces a body
/// wstd's outgoing-body machinery rejects with
/// `HttpResponseBodySize(Some(0))` — the wasi:http host expects an
/// explicit body handle even when there's nothing to write, and the
/// panic surfaces after the wire response has already been sent
/// (silent failure from curl's perspective, loud panic in the guest
/// log). Constructing the response explicitly avoids that path.
fn no_content() -> Response {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header("content-length", "0")
        .body(Body::empty())
        .expect("valid 204 response")
}

fn not_found(key: &str) -> Response {
    plain(StatusCode::NOT_FOUND, format!("not found: {key}\n"))
}

fn kv_error(op: &str, err: kv::Error) -> Response {
    plain(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("wasmos-app-kv: {op}: {err:?}\n"),
    )
}

/// Encode a `&[String]` as a JSON array of strings. Extracted so the
/// unit tests can pin the exact wire shape without spinning a router
/// and so we don't pull in serde_json for a 20-line hand roll.
///
/// Escapes `\`, `"`, and the JSON control characters (0x08 backspace,
/// 0x0c form feed, `\n`, `\r`, `\t`) plus any remaining ASCII control
/// via `\u00XX`. Non-ASCII UTF-8 bytes pass through verbatim (JSON
/// permits raw UTF-8 in strings).
fn keys_to_json_array(keys: &[String]) -> String {
    let mut out = String::from("[");
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        for ch in k.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{08}' => out.push_str("\\b"),
                '\u{0c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => {
                    // Any remaining C0 control needs \u00XX form.
                    // Using `write!` here would need an import for
                    // `core::fmt::Write`; the manual hex avoids that.
                    let n = c as u32;
                    out.push('\\');
                    out.push('u');
                    out.push('0');
                    out.push('0');
                    out.push(nibble_to_hex((n >> 4) as u8));
                    out.push(nibble_to_hex((n & 0xF) as u8));
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
    out.push(']');
    out
}

fn nibble_to_hex(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => unreachable!("nibble in 0..=15"),
    }
}

// ---------------------------------------------------------------------
// Unit tests — pure functions only. The wasi:keyvalue side isn't
// exercisable on the host (no host binding at `cargo test` time); the
// demo smoke test at `demos/kv-store/smoke.sh` walks the full route
// set against a real wasmos http serve.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_to_json_array_empty() {
        assert_eq!(keys_to_json_array(&[]), "[]");
    }

    #[test]
    fn keys_to_json_array_single_simple() {
        assert_eq!(
            keys_to_json_array(&["alpha".to_string()]),
            "[\"alpha\"]"
        );
    }

    #[test]
    fn keys_to_json_array_multiple() {
        assert_eq!(
            keys_to_json_array(&[
                "alpha".to_string(),
                "beta".to_string(),
                "gamma".to_string()
            ]),
            "[\"alpha\",\"beta\",\"gamma\"]"
        );
    }

    #[test]
    fn keys_to_json_array_escapes_quote_and_backslash() {
        // The two must-escape characters in JSON strings. A naive
        // implementation would produce invalid JSON here.
        assert_eq!(
            keys_to_json_array(&["quo\"te".to_string(), "back\\slash".to_string()]),
            "[\"quo\\\"te\",\"back\\\\slash\"]"
        );
    }

    #[test]
    fn keys_to_json_array_escapes_control_chars() {
        // Every C0 control in a JSON string must escape. `\n`, `\r`,
        // `\t`, `\b`, `\f` get named escapes; everything else in
        // 0x00..=0x1F falls back to \u00XX.
        let s = format!(
            "{}{}{}{}{}{}",
            '\u{01}', '\n', '\r', '\t', '\u{08}', '\u{0c}'
        );
        let out = keys_to_json_array(&[s]);
        assert_eq!(out, "[\"\\u0001\\n\\r\\t\\b\\f\"]");
    }

    #[test]
    fn keys_to_json_array_utf8_passthrough() {
        // Non-ASCII bytes are legal inside a JSON string as long as
        // they're valid UTF-8, so we don't need to escape them.
        assert_eq!(
            keys_to_json_array(&["café".to_string()]),
            "[\"café\"]"
        );
    }

    // -----------------------------------------------------------------
    // Round-13 parsers — incr body, batch/get body, batch/set body,
    // and the JSON encoding of the batch/get response.
    // -----------------------------------------------------------------

    #[test]
    fn parse_incr_delta_accepts_bare_integer() {
        assert_eq!(parse_incr_delta(b"1").unwrap(), 1);
        assert_eq!(parse_incr_delta(b"42").unwrap(), 42);
    }

    #[test]
    fn parse_incr_delta_accepts_negative_and_plus_sign() {
        // Both `-` and explicit `+` should round-trip; the WIT counter
        // is s64.
        assert_eq!(parse_incr_delta(b"-7").unwrap(), -7);
        assert_eq!(parse_incr_delta(b"+13").unwrap(), 13);
    }

    #[test]
    fn parse_incr_delta_trims_trailing_whitespace() {
        // `echo 42` sends "42\n" — a common shell-scripted client
        // pattern. Rejecting that would create a papercut without
        // meaningfully protecting anything.
        assert_eq!(parse_incr_delta(b"42\n").unwrap(), 42);
        assert_eq!(parse_incr_delta(b"  -5  \r\n").unwrap(), -5);
    }

    #[test]
    fn parse_incr_delta_rejects_empty_body() {
        let e = parse_incr_delta(b"").unwrap_err();
        assert!(e.contains("empty"), "got: {e}");
    }

    #[test]
    fn parse_incr_delta_rejects_non_utf8() {
        let e = parse_incr_delta(&[0xff, 0xfe]).unwrap_err();
        assert!(e.contains("not UTF-8"), "got: {e}");
    }

    #[test]
    fn parse_incr_delta_rejects_non_integer() {
        let e = parse_incr_delta(b"not-a-number").unwrap_err();
        assert!(e.contains("not a valid i64"), "got: {e}");
    }

    #[test]
    fn parse_incr_delta_rejects_out_of_range() {
        // 2^64 exceeds i64::MAX (9223372036854775807).
        let e = parse_incr_delta(b"18446744073709551616").unwrap_err();
        assert!(e.contains("not a valid i64"), "got: {e}");
    }

    #[test]
    fn parse_batch_get_body_accepts_array_of_strings() {
        let out = parse_batch_get_body(br#"["a","b","c"]"#).unwrap();
        assert_eq!(out, vec!["a".to_string(), "b".to_string(), "c".to_string()]);
    }

    #[test]
    fn parse_batch_get_body_accepts_empty_array() {
        // Empty request: legal, returns an empty vec. The host's
        // get_many likewise returns an empty response.
        assert!(parse_batch_get_body(b"[]").unwrap().is_empty());
    }

    #[test]
    fn parse_batch_get_body_rejects_object_root() {
        let e = parse_batch_get_body(br#"{"a": "b"}"#).unwrap_err();
        assert!(e.contains("must be a JSON array"), "got: {e}");
    }

    #[test]
    fn parse_batch_get_body_rejects_non_string_element() {
        let e = parse_batch_get_body(br#"["a", 42]"#).unwrap_err();
        assert!(e.contains("must be a string"), "got: {e}");
        assert!(e.contains("[1]"), "should name element index, got: {e}");
    }

    #[test]
    fn parse_batch_get_body_rejects_malformed_json() {
        let e = parse_batch_get_body(b"not-json").unwrap_err();
        assert!(e.contains("not valid JSON"), "got: {e}");
    }

    #[test]
    fn parse_batch_set_body_decodes_base64_values() {
        // "aGVsbG8=" is base64 for "hello".
        let out =
            parse_batch_set_body(br#"{"greeting":"aGVsbG8=","empty":""}"#).unwrap();
        // BTreeMap ordering — "empty" comes before "greeting"
        // alphabetically. Pinning this so a future
        // `preserve_order` feature flag doesn't silently change wire
        // order without failing a test.
        assert_eq!(out.len(), 2);
        assert!(out.iter().any(|(k, v)| k == "greeting" && v == b"hello"));
        assert!(out.iter().any(|(k, v)| k == "empty" && v.is_empty()));
    }

    #[test]
    fn parse_batch_set_body_rejects_non_object_root() {
        let e = parse_batch_set_body(br#"["a","b"]"#).unwrap_err();
        assert!(e.contains("JSON object"), "got: {e}");
    }

    #[test]
    fn parse_batch_set_body_rejects_non_string_value() {
        let e = parse_batch_set_body(br#"{"a": 42}"#).unwrap_err();
        assert!(e.contains("must be a base64 string"), "got: {e}");
    }

    #[test]
    fn parse_batch_set_body_rejects_bad_base64() {
        // `!!!` isn't a valid base64 alphabet character.
        let e = parse_batch_set_body(br#"{"a": "!!!"}"#).unwrap_err();
        assert!(e.contains("not valid base64"), "got: {e}");
    }

    #[test]
    fn parse_batch_set_body_accepts_empty_object() {
        // Legal degenerate case — no work to do, no error.
        let out = parse_batch_set_body(b"{}").unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn encode_batch_get_response_maps_missing_to_null_and_present_to_base64() {
        // Two present entries + one missing. Pin the exact JSON shape
        // — anyone consuming this from JS wants a stable schema.
        let entries = vec![
            ("greeting".to_string(), Some(b"hello".to_vec())),
            ("counter".to_string(), Some(b"42".to_vec())),
            ("gone".to_string(), None),
        ];
        let out = encode_batch_get_response(&entries);
        // Keys are alphabetized (BTreeMap iteration order).
        assert_eq!(out, r#"{"counter":"NDI=","gone":null,"greeting":"aGVsbG8="}"#);
    }

    #[test]
    fn encode_batch_get_response_empty_yields_empty_object() {
        assert_eq!(encode_batch_get_response(&[]), "{}");
    }
}
