//! `WasiHttpBackend` — the real HTTP transport for
//! [`RemoteChronosBackend`](crate::RemoteChronosBackend) closing the
//! ADR-0015 §Rollout S7 real-transport landing.
//!
//! Each RPC method:
//!
//! 1. Builds the [`crate::wire`] request struct from the caller's args
//!    and serialises it to JSON.
//! 2. POSTs the JSON body to `<endpoint>/<procedure>` via
//!    `wasi:http/outgoing-handler.handle`.
//! 3. Blocks the current task on the
//!    [`wasi:io/poll.pollable`](wasi::io::poll::Pollable) the
//!    `future-incoming-response` publishes — a `sync`-shaped façade
//!    over the underlying wasi async so callers keep the sync trait
//!    signature `RemoteChronosBackend` already commits to (the crate
//!    rustdoc explains why sync is the base shape).
//! 4. Reads the response body, projects the HTTP status + JSON body
//!    onto either a decoded return value or a
//!    [`SchedulerError`](wasmos_chronos::types::SchedulerError) per
//!    [`crate::wire::status_for_error`] / [`crate::wire::error_from_status`].
//!
//! # Target coverage
//!
//! The [`wasi`] 0.14 crate ships stub bindings for non-wasm targets
//! (`unreachable!()` under the covers) so this module compiles on
//! native — a downstream test binary that only exercises the
//! wire-format layer can still link. At runtime the module requires a
//! WASI 0.2 host that provides `wasi:http/outgoing-handler`; on
//! native the stubs trap immediately. `browser-wasi` Phase 2 provides
//! this surface via `browser:fetch/fetch@0.2.0` — a wasm-component
//! linked against this crate for `wasm32-wasip2` runs verbatim in a
//! browser.
//!
//! # Body-size limits + timeouts
//!
//! browser-wasi Phase 2 caps buffered request/response bodies at
//! 16 MiB and ignores `request-options` timeouts (documented in
//! `~/git/browser-wasi/README.md`). This backend passes `None` for
//! options — the caller can't tune either surface today. When the
//! Phase 2.1 streaming landing arrives, the backend can grow a
//! `RequestOptions` argument on the constructor without a wire-format
//! break.

use std::io::Write as _;

use wasi::http::outgoing_handler;
use wasi::http::types::{
    ErrorCode, Fields, IncomingBody, IncomingResponse, Method, OutgoingBody, OutgoingRequest,
    Scheme,
};
use wasi::io::streams::StreamError;

use wasmos_chronos::store::{JobPage, JobsFilter};
use wasmos_chronos::types::{
    Datetime, Job, JobId, JobSpec, PrincipalRef, SchedulerError,
};

use crate::wire::{
    error_from_status, CreateJobRequest, CreateJobResponse, GetJobRequest, GetJobResponse,
    ListJobsRequest, ListJobsResponse, PROC_CREATE_JOB, PROC_GET_JOB, PROC_LIST_JOBS,
};
use crate::{RemoteChronosBackend, BROWSER_DELEGATE_ERROR_PREFIX};

/// Maximum response-body byte count this backend will buffer before
/// giving up with a `StorageError`. Matches the `browser:fetch` Phase
/// 2 cap (16 MiB) so a legitimate response can always fit; anything
/// larger is a symptom of a runaway remote and stops here rather than
/// exhausting the browser tab's memory.
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// HTTP transport that satisfies [`RemoteChronosBackend`] over
/// `wasi:http/outgoing-handler`. See the module rustdoc for the
/// per-method wire shape and target-coverage matrix.
pub struct WasiHttpBackend {
    endpoint: ParsedEndpoint,
}

impl std::fmt::Debug for WasiHttpBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasiHttpBackend")
            .field("endpoint", &self.endpoint.raw)
            .finish()
    }
}

impl WasiHttpBackend {
    /// Construct a backend that POSTs to `<endpoint>/<procedure>` for
    /// each RPC.
    ///
    /// `endpoint` is a full URL — `https://chronos.example.com/api`
    /// or `http://localhost:8080/`. Only `http` + `https` are
    /// supported; anything else surfaces as an
    /// [`SchedulerError::InvalidPolicy`] on the first call rather
    /// than at construction (constructor stays infallible so this
    /// type is easy to hold in a `Cell` / `OnceLock` before the URL
    /// is known to be reachable). The endpoint may include a base
    /// path — the transport appends `/<procedure>` to it, collapsing
    /// double slashes.
    ///
    /// # Panics
    ///
    /// Never. Constructor is deliberately infallible; errors surface
    /// on the first RPC call so an embedder can hold a partially
    /// configured backend at boot without a fallible-init dance.
    #[must_use]
    pub fn new(endpoint: impl Into<String>) -> Self {
        let endpoint = endpoint.into();
        Self {
            endpoint: ParsedEndpoint::from_raw(endpoint),
        }
    }

    /// Endpoint the backend was constructed with (verbatim, before
    /// per-call path assembly).
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint.raw
    }

    /// Serialise `body`, POST it to `<endpoint>/<procedure>`, and
    /// return the response's decoded return-type on success or the
    /// projected [`SchedulerError`] on failure. Shared plumbing for
    /// every trait method.
    fn post_json<Req, Resp>(&self, procedure: &str, body: &Req) -> Result<Resp, SchedulerError>
    where
        Req: serde::Serialize,
        Resp: for<'de> serde::Deserialize<'de>,
    {
        let raw_body = serde_json::to_vec(body).map_err(|e| {
            SchedulerError::InternalError(format!(
                "{BROWSER_DELEGATE_ERROR_PREFIX}: serialize {procedure} request: {e}"
            ))
        })?;

        let path = self.endpoint.path_for(procedure);
        let parsed = self
            .endpoint
            .parts
            .as_ref()
            .ok_or_else(|| endpoint_error(procedure, &self.endpoint.raw))?;

        let req = build_request(&parsed.scheme, &parsed.authority, &path, &raw_body)
            .map_err(|e| storage_err(procedure, &e))?;

        let future =
            outgoing_handler::handle(req, None).map_err(|e| handle_error(procedure, &e))?;

        let pollable = future.subscribe();
        pollable.block();

        // `get()` returns `Some(Ok(inner))` once the outer future is
        // resolved; the inner `Ok/Err` distinguishes protocol-level
        // failures from a delivered response.
        let inner = future
            .get()
            .ok_or_else(|| {
                SchedulerError::InternalError(format!(
                    "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: future-incoming-response \
                     not ready after block()"
                ))
            })?
            .map_err(|()| {
                SchedulerError::InternalError(format!(
                    "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: future-incoming-response \
                     already consumed"
                ))
            })?
            .map_err(|e| handle_error(procedure, &e))?;

        let (status, body) = consume_response(procedure, inner)?;

        if (200..300).contains(&status) {
            serde_json::from_slice::<Resp>(&body).map_err(|e| {
                SchedulerError::StorageError(format!(
                    "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: decode success body: {e}; \
                     raw len={}",
                    body.len()
                ))
            })
        } else {
            // Failure body: prefer the standard `SchedulerError`
            // envelope; fall back to the status-based projection if
            // the body doesn't decode (a remote outside our contract).
            if let Ok(err) = serde_json::from_slice::<SchedulerError>(&body) {
                Err(err)
            } else {
                let msg = String::from_utf8_lossy(&body);
                Err(error_from_status(status, &msg))
            }
        }
    }
}

/// Convert a `wasi:http/error-code` into a stable browser-delegate
/// `SchedulerError::StorageError` message. Every arm is preserved as
/// a diagnostic so an operator debugging a browser-side failure sees
/// the specific transport code the runtime raised.
fn handle_error(procedure: &str, e: &ErrorCode) -> SchedulerError {
    SchedulerError::StorageError(format!(
        "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: wasi:http/outgoing-handler error: {e:?}"
    ))
}

/// Wrap a generic transport error (URL parse, body-build) as a
/// `StorageError` with the stable prefix.
fn storage_err(procedure: &str, msg: &str) -> SchedulerError {
    SchedulerError::StorageError(format!(
        "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: {msg}"
    ))
}

/// Constructor-time endpoint that could not be parsed → make it
/// visible at the first RPC call rather than swallowing it silently.
fn endpoint_error(procedure: &str, raw: &str) -> SchedulerError {
    SchedulerError::InvalidPolicy(format!(
        "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: endpoint {raw:?} is not a valid \
         http(s):// URL"
    ))
}

/// Consume an [`IncomingResponse`], returning its status + fully
/// buffered body bytes. Enforces [`MAX_RESPONSE_BYTES`].
//
// `resp` is passed by value even though only `&self` methods are
// called on it — the WIT resource must be dropped when this function
// returns to close the underlying HTTP response, so ownership stays
// with the helper.
#[allow(clippy::needless_pass_by_value)]
fn consume_response(
    procedure: &str,
    resp: IncomingResponse,
) -> Result<(u16, Vec<u8>), SchedulerError> {
    let status = resp.status();

    let body: IncomingBody = resp.consume().map_err(|()| {
        SchedulerError::StorageError(format!(
            "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: incoming-body already consumed"
        ))
    })?;

    let stream = body.stream().map_err(|()| {
        SchedulerError::StorageError(format!(
            "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: incoming-body stream already taken"
        ))
    })?;

    let mut buf = Vec::new();
    loop {
        // `blocking_read` returns up to N bytes; empty return is
        // allowed and just means "poll again". The stream signals
        // completion via `StreamError::Closed`.
        match stream.blocking_read(8 * 1024) {
            Ok(chunk) => {
                if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                    return Err(SchedulerError::StorageError(format!(
                        "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: response exceeded \
                         {MAX_RESPONSE_BYTES}-byte buffer cap"
                    )));
                }
                buf.extend_from_slice(&chunk);
            }
            Err(StreamError::Closed) => break,
            Err(StreamError::LastOperationFailed(err)) => {
                return Err(SchedulerError::StorageError(format!(
                    "{BROWSER_DELEGATE_ERROR_PREFIX}: {procedure}: read body: {}",
                    err.to_debug_string()
                )));
            }
        }
    }

    // Drop the stream before dropping the parent `IncomingBody` —
    // enforced by the WIT resource-lifetime contract; the wit-bindgen
    // Drop impls would trap otherwise.
    drop(stream);
    drop(IncomingBody::finish(body));

    Ok((status, buf))
}

/// Build an [`OutgoingRequest`] with the JSON body already written +
/// finished. Callers pass the parsed scheme/authority/path so this
/// helper stays free of URL-parsing responsibilities.
fn build_request(
    scheme: &Scheme,
    authority: &str,
    path_with_query: &str,
    body_bytes: &[u8],
) -> Result<OutgoingRequest, String> {
    let headers = Fields::new();
    headers
        .append("content-type", b"application/json")
        .map_err(|e| format!("append content-type: {e:?}"))?;
    headers
        .append(
            "content-length",
            body_bytes.len().to_string().as_bytes(),
        )
        .map_err(|e| format!("append content-length: {e:?}"))?;
    headers
        .append("accept", b"application/json")
        .map_err(|e| format!("append accept: {e:?}"))?;

    let req = OutgoingRequest::new(headers);
    req.set_method(&Method::Post)
        .map_err(|()| "set method POST".to_string())?;
    req.set_scheme(Some(scheme))
        .map_err(|()| "set scheme".to_string())?;
    req.set_authority(Some(authority))
        .map_err(|()| format!("set authority {authority:?}"))?;
    req.set_path_with_query(Some(path_with_query))
        .map_err(|()| format!("set path {path_with_query:?}"))?;

    // Write + finish the outgoing body.
    let outgoing_body: OutgoingBody = req.body().map_err(|()| "outgoing-body already taken".to_string())?;
    {
        let mut out = outgoing_body
            .write()
            .map_err(|()| "outgoing-body write stream already taken".to_string())?;
        // `write_all` + `flush` bounce onto the wit-bindgen `Write`
        // impl which wraps `blocking_write_and_flush`.
        out.write_all(body_bytes).map_err(|e| format!("write body: {e}"))?;
        out.flush().map_err(|e| format!("flush body: {e}"))?;
        // Drop the writable stream so `finish` doesn't trap.
    }
    OutgoingBody::finish(outgoing_body, None)
        .map_err(|e| format!("finish outgoing-body: {e:?}"))?;

    Ok(req)
}

/// Parsed URL split into the parts wasi:http needs. Splitting at
/// construction (rather than on every call) keeps the per-call path
/// hot; failing softly (falling back to `None`) lets the constructor
/// stay infallible per the type's rustdoc contract.
struct ParsedEndpoint {
    raw: String,
    parts: Option<EndpointParts>,
}

#[derive(Clone)]
struct EndpointParts {
    scheme: Scheme,
    authority: String,
    base_path: String, // never has a trailing `/`; empty means root
}

impl ParsedEndpoint {
    fn from_raw(raw: String) -> Self {
        let parts = parse_endpoint(&raw);
        Self { raw, parts }
    }

    fn path_for(&self, procedure: &str) -> String {
        let base = self
            .parts
            .as_ref()
            .map_or("", |p| p.base_path.as_str());
        if base.is_empty() {
            format!("/{procedure}")
        } else {
            format!("{base}/{procedure}")
        }
    }
}

/// Minimal URL parser — extracts scheme (`http`/`https`),
/// authority (host + optional port), and base path. Deliberately
/// avoids pulling `url = "2"` as a dep to keep the crate compile
/// graph slim; the accepted syntax is a strict subset of RFC 3986
/// covering `http(s)://host[:port][/base/path][/][?...]`. Anything
/// else returns `None` and surfaces at the first RPC call.
fn parse_endpoint(raw: &str) -> Option<EndpointParts> {
    let (scheme_str, rest) = raw.split_once("://")?;
    let scheme = match scheme_str.to_ascii_lowercase().as_str() {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        _ => return None,
    };
    // Strip any fragment/query — server requires POST with body,
    // caller shouldn't be attaching query strings to the base URL.
    let rest = rest.split(&['?', '#'][..]).next().unwrap_or(rest);
    let (authority, path) = match rest.split_once('/') {
        Some((auth, path)) => (auth.to_string(), format!("/{}", path.trim_end_matches('/'))),
        None => (rest.to_string(), String::new()),
    };
    if authority.is_empty() {
        return None;
    }
    // Normalise `path` — empty or bare `/` collapses to empty so
    // `path_for` builds `/procedure` (not `//procedure`).
    let base_path = if path == "/" { String::new() } else { path };
    Some(EndpointParts {
        scheme,
        authority,
        base_path,
    })
}

// ---------------------------------------------------------------------
// The RemoteChronosBackend impl
// ---------------------------------------------------------------------

impl RemoteChronosBackend for WasiHttpBackend {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let resp: CreateJobResponse =
            self.post_json(PROC_CREATE_JOB, &CreateJobRequest { spec, created_by, now })?;
        Ok(resp.job)
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        let resp: GetJobResponse = self.post_json(PROC_GET_JOB, &GetJobRequest { id })?;
        Ok(resp.job)
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        let resp: ListJobsResponse =
            self.post_json(PROC_LIST_JOBS, &ListJobsRequest::from(filter))?;
        Ok(JobPage {
            jobs: resp.jobs,
            page: resp.page,
        })
    }

    // `update-job`, `pause-job`, `resume-job`, `delete-job`, and
    // `cancel-execution` intentionally fall back to the trait
    // defaults returning `unwired("<op>")`. The wire format for
    // those procedures is not yet specified in `crate::wire`;
    // extending the wire-format + overriding these methods is a
    // follow-up landing that does not require another substrate
    // change. Documented in the crate README's "What's wired vs
    // deferred" table.
}

// ---------------------------------------------------------------------
// Unit tests — endpoint parsing + path assembly + unwired-op stability.
// The wire encode/decode path is fully covered by `crate::wire::tests`;
// a real end-to-end smoke needs a browser-wasi runtime (see the
// README §"Browser smoke test").
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_without_base_path_targets_root_slash_procedure() {
        let ep = ParsedEndpoint::from_raw("https://chronos.example.com".into());
        let parts = ep.parts.as_ref().expect("must parse");
        assert!(matches!(parts.scheme, Scheme::Https));
        assert_eq!(parts.authority, "chronos.example.com");
        assert_eq!(parts.base_path, "");
        assert_eq!(ep.path_for("create-job"), "/create-job");
    }

    #[test]
    fn endpoint_with_trailing_slash_normalises_to_root() {
        let ep = ParsedEndpoint::from_raw("http://localhost:8080/".into());
        let parts = ep.parts.as_ref().expect("must parse");
        assert!(matches!(parts.scheme, Scheme::Http));
        assert_eq!(parts.authority, "localhost:8080");
        assert_eq!(parts.base_path, "");
        assert_eq!(ep.path_for("get-job"), "/get-job");
    }

    #[test]
    fn endpoint_with_base_path_prepends_it() {
        let ep = ParsedEndpoint::from_raw("https://chronos.example.com/api/v1".into());
        let parts = ep.parts.as_ref().expect("must parse");
        assert_eq!(parts.base_path, "/api/v1");
        assert_eq!(ep.path_for("create-job"), "/api/v1/create-job");
        assert_eq!(ep.path_for("list-jobs"), "/api/v1/list-jobs");
    }

    #[test]
    fn endpoint_with_base_path_trailing_slash_collapses() {
        let ep = ParsedEndpoint::from_raw("https://chronos.example.com/api/v1/".into());
        let parts = ep.parts.as_ref().expect("must parse");
        assert_eq!(parts.base_path, "/api/v1");
        assert_eq!(ep.path_for("create-job"), "/api/v1/create-job");
    }

    #[test]
    fn endpoint_strips_query_and_fragment() {
        let ep = ParsedEndpoint::from_raw(
            "https://chronos.example.com/api?foo=bar#frag".into(),
        );
        let parts = ep.parts.as_ref().expect("must parse");
        assert_eq!(parts.base_path, "/api");
    }

    #[test]
    fn unsupported_scheme_defers_error_to_first_call() {
        let backend = WasiHttpBackend::new("ftp://example.com".to_string());
        assert!(backend.endpoint.parts.is_none());
        // Construct is infallible; the error only fires when the
        // caller actually invokes an RPC — matches the type's
        // rustdoc contract.
    }

    #[test]
    fn missing_authority_is_unparseable() {
        let ep = ParsedEndpoint::from_raw("https:///no-host".into());
        assert!(ep.parts.is_none());
    }

    #[test]
    fn defaults_still_return_unwired_on_wasi_http_backend() {
        // Ops the WasiHttpBackend doesn't override (update-job,
        // pause-job, resume-job, delete-job, cancel-execution) must
        // keep returning the stable `unwired()` UnsupportedGuarantee
        // via the trait's default impl. Constructing a backend with a
        // bogus endpoint is fine — the not-yet-wired ops short-circuit
        // in `unwired()` before any HTTP call is attempted, so the
        // test can run on native without a runtime.
        use uuid::Uuid;
        let backend = WasiHttpBackend::new("https://unused.example.com".to_string());
        let err = backend
            .pause_job(
                Uuid::now_v7(),
                1,
                PrincipalRef {
                    kind: wasmos_chronos::types::PrincipalKind::Service,
                    id: "test".into(),
                },
                Datetime::from_unix_secs(0),
            )
            .expect_err("pause-job is default-methoded on WasiHttpBackend");
        match err {
            SchedulerError::UnsupportedGuarantee(msg) => {
                assert!(msg.contains(BROWSER_DELEGATE_ERROR_PREFIX));
                assert!(msg.contains("pause-job"));
                assert!(msg.contains("not wired"));
            }
            other => panic!("expected UnsupportedGuarantee, got {other:?}"),
        }
    }
}
