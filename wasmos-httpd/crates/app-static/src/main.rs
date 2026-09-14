//! WasmOS static-file server component.
//!
//! Serves files out of one or more preopened wasi:filesystem
//! directories, routing incoming URL paths against each preopen's
//! guest name (longest-prefix match wins). The component owns no
//! filesystem access on its own — the host
//! (`wasmos http serve --preopen HOST:GUEST …/wasmos_app_static.wasm`)
//! grants exactly the directories named on the CLI, and this guest can
//! read only inside those grants. That is the whole point of this
//! component: it exists to make the "capability-in, server-out"
//! framing concrete for the filesystem case.
//!
//! Round 11 adds:
//! - streaming responses (over wasi:filesystem `read-via-stream`)
//! - strong ETag / `If-None-Match` / 304 Not Modified
//! - byte-range requests (single range only)
//! - gzip compression on textual MIME types (Accept-Encoding: gzip)
//!
//! Round fanout-2 adds:
//! - multi-preopen routing: `--preopen ./www:/www --preopen ./docs:/docs`
//!   routes `/www/*` to the first preopen and `/docs/*` to the second.
//! - a single preopen mapped to guest name `/` (or empty) keeps the
//!   round-11 "root mount" shape: every URL is served from that one
//!   directory.
//!
//! Still not in scope:
//! - multi-range with `multipart/byteranges`
//! - `If-Modified-Since` / weak ETags
//! - brotli
//! - directory listing
//! - write access
//!
//! Build: `cargo build --release -p wasmos-app-static --target wasm32-wasip2`
//! Serve: `wasmos http serve target/wasm32-wasip2/release/wasmos_app_static.wasm \
//!            --listen 127.0.0.1:9099 --preopen ./demos/static-site/www:/www`

use std::io::Write as _;
use std::num::NonZeroUsize;
use std::sync::{Mutex, OnceLock};

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;

use wasip2::filesystem::preopens;
use wasip2::filesystem::types::{
    Datetime, Descriptor, DescriptorFlags, DescriptorType, ErrorCode, OpenFlags, PathFlags,
};

use futures_lite::stream::{self, StreamExt};
use lru::LruCache;
use wstd::io::AsyncInputStream;

// ---------------------------------------------------------------------
// Constants / tunables.
// ---------------------------------------------------------------------

/// Chunk size for the streaming body path. Small enough to keep
/// per-response memory bounded, big enough that host↔guest copy
/// overhead per read is amortized.
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum entries in the in-memory ETag cache. Per-component-instance
/// (cleared on restart); 1024 is enough to cover a small static site
/// with room to spare, and small enough that the LRU map itself is
/// well under 1 MiB in the worst case (path strings + short hex digests).
const CACHE_CAP: usize = 1024;

// ---------------------------------------------------------------------
// ETag cache.
// ---------------------------------------------------------------------

/// One cache row. Everything a subsequent request needs to decide
/// "is this file still the same? if so, reuse etag".
#[derive(Clone, Debug)]
struct CacheEntry {
    /// Fully quoted ETag value, ready to emit as-is: `"abcdef..."`.
    etag: String,
    /// mtime seconds / nanoseconds, or None if the host doesn't
    /// maintain a modification timestamp for this file. When mtime
    /// is unavailable we treat every request as a cache-miss on
    /// key match (still cheap: the cache key is the path, so a
    /// unknown-mtime file re-hashes on every request but never
    /// grows the LRU beyond a single slot).
    mtime_secs: Option<u64>,
    mtime_ns: Option<u32>,
}

/// The one and only ETag cache. `OnceLock<Mutex<...>>` because
/// `Mutex::new` isn't const in this MSRV, and we need the whole thing
/// to be `Sync + 'static` so it survives across handler invocations.
static ETAG_CACHE: OnceLock<Mutex<LruCache<String, CacheEntry>>> = OnceLock::new();

fn etag_cache() -> &'static Mutex<LruCache<String, CacheEntry>> {
    ETAG_CACHE.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(CACHE_CAP).expect("CACHE_CAP > 0"),
        ))
    })
}

/// Compare a `Datetime` from a fresh stat() against a cache row's
/// mtime. Returns true if we believe the file hasn't changed. If
/// either side is None we conservatively return false (treat as
/// "changed" so we rehash and update the cache).
fn mtime_matches(fresh: Option<Datetime>, entry: &CacheEntry) -> bool {
    match (fresh, entry.mtime_secs, entry.mtime_ns) {
        (Some(dt), Some(s), Some(n)) => dt.seconds == s && dt.nanoseconds == n,
        _ => false,
    }
}

// ---------------------------------------------------------------------
// Router.
// ---------------------------------------------------------------------

#[wstd_axum::http_server]
fn main() -> Router {
    // Every incoming URL hits the same handler. Router isn't doing
    // much routing here — the interesting logic is path resolution
    // against the preopened tree — but going through axum keeps the
    // component shape identical to `crates/app-axum`, which was the
    // point of this round: swap the app, keep the host + framework.
    Router::new().fallback(serve_static)
}

// ---------------------------------------------------------------------
// The handler.
// ---------------------------------------------------------------------

/// The single request handler. Reads the URI path, resolves the file
/// against the preopen (with index.html fallback for directories),
/// consults the ETag cache, and returns one of:
///
/// - `304 Not Modified` — request's `If-None-Match` matches cached etag
/// - `416 Range Not Satisfiable` — malformed `Range` header
/// - `206 Partial Content` — valid single-range request
/// - `200 OK` with `Content-Encoding: gzip` — textual MIME + `Accept-Encoding: gzip`
/// - `200 OK` — everything else
///
/// The response body is streamed from wasi:filesystem's
/// `read-via-stream` whenever the file bytes aren't already in memory
/// for another reason (cache-miss forces a full read to hash;
/// compression forces a full read to feed the encoder).
async fn serve_static(headers: HeaderMap, uri: Uri) -> Response {
    let raw_path = uri.path();
    let request_path_for_error = raw_path.to_string();

    // Sanitize the URL path into a Vec<&str> of guest-safe segments.
    // Rejects `.` / `..` / empty (other than the leading slash) — see
    // `sanitize_url_path` for the rationale + defense-in-depth notes.
    let segments = match sanitize_url_path(raw_path) {
        Ok(s) => s,
        Err(reason) => {
            return plain(
                StatusCode::BAD_REQUEST,
                format!("bad request: {reason}\n"),
            );
        }
    };

    // Ask the host for the preopens. This is one round-trip into
    // wasi:filesystem per request — cheap enough that we don't cache
    // it, and re-fetching keeps us honest about any host that
    // could ever change the preopen set at runtime.
    let dirs = preopens::get_directories();
    if dirs.is_empty() {
        return plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "no preopened directories: run with `--preopen HOST:GUEST`\n".to_string(),
        );
    }

    // Route the request URL against the preopen guest names. Longest
    // prefix wins; a single preopen mapped to "/" (or empty) is a
    // root mount that catches every path — that's the round-11
    // compat shape.
    let guest_names: Vec<String> = dirs.iter().map(|(_, name)| name.clone()).collect();
    let route_path = if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segments.join("/"))
    };
    let (preopen_index, remainder) = match route_preopen(&route_path, &guest_names) {
        RouteResult::Match { index, remainder } => (index, remainder),
        RouteResult::NoMatch => {
            return not_found_no_route(&request_path_for_error, &guest_names);
        }
    };
    // Extract the owning Descriptor for the matched preopen. `.nth`
    // consumes the Vec (dropping the other descriptors), which is what
    // we want — we only need one preopen per request.
    let (root, matched_guest_name) = dirs
        .into_iter()
        .nth(preopen_index)
        .expect("route_preopen returned in-bounds index");

    // Resolve the file (with index.html fallback for directories).
    // `resolve_file` returns the owned Descriptor so we can either
    // read-to-mem (for ETag hashing / compression) OR stream via
    // `read_via_stream` without a second open_at.
    //
    // `remainder` is the URL path stripped of the matched preopen
    // prefix — same shape the round-11 code passed in (empty string
    // for the preopen root, `nested/x.html` otherwise).
    let joined = remainder;
    let (desc, stat, resolved_name, sub_cache_key) = match resolve_file(&root, &joined) {
        Ok(t) => t,
        Err(_) => return not_found(&request_path_for_error),
    };
    // Prefix the cache key with the normalized guest name so two
    // preopens with the same relative path (e.g. both have
    // `index.html`) don't collide in the ETag LRU.
    let cache_key = format!("{}::{}", normalize_guest_name(&matched_guest_name), sub_cache_key);

    let file_size = stat.size;
    let ctype = mime_guess::from_path(&resolved_name)
        .first_or_octet_stream()
        .to_string();

    // ETag: hit-or-miss on the cache. On miss we have to read the
    // whole file to hash it; we keep those bytes around so callers
    // downstream can serve from memory without a second read.
    let (etag, cached_bytes) = match cache_lookup(&cache_key, stat.data_modification_timestamp) {
        Some(entry) => (entry.etag, None),
        None => {
            let bytes = match read_whole_descriptor(&desc, file_size) {
                Ok(b) => b,
                Err(_) => return not_found(&request_path_for_error),
            };
            let hex = blake3::hash(&bytes).to_hex();
            let etag = format!("\"{}\"", hex.as_str());
            cache_insert(
                cache_key,
                CacheEntry {
                    etag: etag.clone(),
                    mtime_secs: stat.data_modification_timestamp.map(|d| d.seconds),
                    mtime_ns: stat.data_modification_timestamp.map(|d| d.nanoseconds),
                },
            );
            (etag, Some(bytes))
        }
    };

    // If-None-Match handling. HTTP allows a comma-separated list of
    // etags plus `*`; we support both. Match is case-sensitive on the
    // quoted form, which is what curl / browsers send back verbatim.
    if let Some(inm) = headers.get("if-none-match").and_then(|v| v.to_str().ok()) {
        if inm_matches(inm, &etag) {
            return Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header("etag", &etag)
                .body(Body::empty())
                .expect("valid 304 response");
        }
    }

    // Range handling. Malformed → 416. Well-formed → 206 with the
    // requested slice. Absent → 200 with the whole body.
    let range = headers.get("range").and_then(|v| v.to_str().ok());
    if let Some(r) = range {
        match parse_range(r, file_size) {
            RangeParse::Ok(start, end_inclusive) => {
                let length = end_inclusive - start + 1;
                let body = build_body(&desc, cached_bytes.as_deref(), start, Some(length));
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header("content-type", ctype)
                    .header("etag", &etag)
                    .header("accept-ranges", "bytes")
                    .header(
                        "content-range",
                        format!("bytes {start}-{end_inclusive}/{file_size}"),
                    )
                    .header("content-length", length)
                    .body(body)
                    .expect("valid 206 response");
            }
            RangeParse::Unsatisfiable => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header("content-type", "text/plain; charset=utf-8")
                    .header("etag", &etag)
                    .header("content-range", format!("bytes */{file_size}"))
                    .body(Body::from("range not satisfiable\n"))
                    .expect("valid 416 response");
            }
        }
    }

    // Gzip decision. Only textual mimes, and only if the client asked.
    // We must have the full body in memory to gzip it — if we only
    // have a Descriptor (cache-hit + no cached bytes) we do the read
    // now. That's OK: gzip candidates are text files, which are
    // small in practice; the streaming benefit really matters for
    // large binary blobs, which we're deliberately not compressing.
    let want_gzip = accept_encoding_has_gzip(&headers) && is_compressible(&ctype);
    if want_gzip {
        let bytes = match cached_bytes {
            Some(b) => b,
            None => match read_whole_descriptor(&desc, file_size) {
                Ok(b) => b,
                Err(_) => return not_found(&request_path_for_error),
            },
        };
        let compressed = match gzip_bytes(&bytes) {
            Ok(c) => c,
            // If compression fails we fall through to the plain
            // path rather than 500 — the client can still consume
            // the uncompressed body.
            Err(_) => {
                return plain_body(StatusCode::OK, ctype, &etag, file_size, Body::from(bytes));
            }
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header("content-type", ctype)
            .header("etag", &etag)
            .header("accept-ranges", "bytes")
            .header("content-encoding", "gzip")
            .header("vary", "accept-encoding")
            // Content-Length reflects the *encoded* size, which we
            // do know exactly since we compressed to a Vec first.
            .header("content-length", compressed.len())
            .body(Body::from(compressed))
            .expect("valid gzip response");
    }

    // Full-body plain 200. On cache-hit stream from wasi:filesystem;
    // on cache-miss serve the bytes we already read for hashing.
    let body = build_body(&desc, cached_bytes.as_deref(), 0, None);
    plain_body(StatusCode::OK, ctype, &etag, file_size, body)
}

/// Assemble a full 200 response body with the standard headers we
/// want on every non-conditional non-range success case.
fn plain_body(
    status: StatusCode,
    ctype: String,
    etag: &str,
    file_size: u64,
    body: Body,
) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", ctype)
        .header("etag", etag)
        .header("accept-ranges", "bytes")
        .header("content-length", file_size)
        .body(body)
        .expect("valid 200 response")
}

// ---------------------------------------------------------------------
// Path resolution.
// ---------------------------------------------------------------------

/// Resolve the URL-derived `joined` path against `root`, following the
/// standard "if it's a directory, serve `<dir>/index.html`" rule. On
/// success returns:
///   - the opened Descriptor (READ)
///   - its stat (size + mtime)
///   - the final filename (used for MIME lookup)
///   - the cache key (final resolved path relative to root)
fn resolve_file(
    root: &Descriptor,
    joined: &str,
) -> Result<
    (
        Descriptor,
        wasip2::filesystem::types::DescriptorStat,
        String,
        String,
    ),
    ErrorCode,
> {
    if joined.is_empty() {
        let d = root.open_at(
            PathFlags::empty(),
            "index.html",
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )?;
        let s = d.stat()?;
        return Ok((d, s, "index.html".to_string(), "index.html".to_string()));
    }

    // First: try as a plain file. `open_at` without `DIRECTORY` opens
    // whatever's there, then we inspect the type — cheaper than a
    // separate `stat_at` on the happy path.
    let opened = root.open_at(
        PathFlags::empty(),
        joined,
        OpenFlags::empty(),
        DescriptorFlags::READ,
    )?;
    let stat = opened.stat()?;
    if let DescriptorType::Directory = stat.type_ {
        // Directory URL — fall back to `<dir>/index.html`. Build
        // the joined path with `/` since that's what wasi:filesystem
        // expects on the wire (POSIX-style separators regardless
        // of the host OS's native path separator).
        let index_path = format!("{joined}/index.html");
        let d = root.open_at(
            PathFlags::empty(),
            &index_path,
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )?;
        let s = d.stat()?;
        Ok((d, s, "index.html".to_string(), index_path))
    } else {
        Ok((opened, stat, joined.to_string(), joined.to_string()))
    }
}

/// Read a whole file descriptor into a Vec<u8>. wasi:filesystem's
/// `read` returns up to N bytes per call (host implementations may
/// short-return even inside a file), so we loop until either the
/// requested `size` bytes have been read or the host tells us EOF.
///
/// Used only on the cache-miss path (where we need the full bytes to
/// compute the ETag hash) and on the compression path (where the
/// encoder needs the whole input). The streaming path uses
/// `read_via_stream` and never allocates a whole-file Vec.
fn read_whole_descriptor(d: &Descriptor, size: u64) -> Result<Vec<u8>, ErrorCode> {
    let mut buf: Vec<u8> = Vec::with_capacity(size as usize);
    let mut offset: u64 = 0;
    loop {
        let remaining = size.saturating_sub(offset);
        if remaining == 0 {
            return Ok(buf);
        }
        let want = remaining.min(64 * 1024);
        let (chunk, eof) = d.read(want, offset)?;
        if chunk.is_empty() {
            // No progress but not marked EOF — treat as EOF anyway
            // rather than spinning forever.
            return Ok(buf);
        }
        offset += chunk.len() as u64;
        buf.extend_from_slice(&chunk);
        if eof {
            return Ok(buf);
        }
    }
}

// ---------------------------------------------------------------------
// Body construction.
// ---------------------------------------------------------------------

/// Build the response body. If `cached_bytes` is Some we already have
/// the full file in memory (from the ETag hash pass), so we just
/// slice + hand back a memory body. Otherwise we open a wasi:filesystem
/// `read-via-stream` at `offset` and, if `limit` is Some, wrap it so
/// the stream stops after N bytes.
///
/// This is the streaming path called for by round 11 — the whole
/// point is that on cache-hit for a large file, we never allocate
/// the full body in guest memory; the response body is a Stream that
/// pulls chunks from wasi:filesystem as the host writes them out
/// through wasi:http.
fn build_body(
    desc: &Descriptor,
    cached_bytes: Option<&[u8]>,
    offset: u64,
    limit: Option<u64>,
) -> Body {
    if let Some(bytes) = cached_bytes {
        let start = offset as usize;
        let end = match limit {
            Some(l) => (start + l as usize).min(bytes.len()),
            None => bytes.len(),
        };
        return Body::from(bytes[start..end].to_vec());
    }

    // Streaming path. `read_via_stream` returns a WASI InputStream
    // starting at `offset` — that IS the escape-hatch round 11
    // wants (via wstd's `AsyncInputStream` wrapper rather than
    // dropping to raw wit-bindgen).
    let wasi_stream = match desc.read_via_stream(offset) {
        Ok(s) => s,
        Err(_) => return Body::empty(),
    };
    let async_stream = AsyncInputStream::new(wasi_stream);
    let chunk_stream = async_stream.into_stream_of(STREAM_CHUNK_BYTES);

    // Wrap the chunk stream so it stops after `limit` bytes. We hold
    // onto `chunks` + `remaining` (Option<u64>) through the unfold's
    // state; when remaining reaches 0 or the underlying stream ends,
    // we return None to close the stream.
    let bounded = stream::unfold((chunk_stream, limit), |(mut chunks, remaining)| async move {
        if let Some(0) = remaining {
            return None;
        }
        match chunks.next().await {
            None => None,
            Some(Err(e)) => Some((Err(e), (chunks, remaining))),
            Some(Ok(bytes)) => {
                let take_len = match remaining {
                    Some(r) => (bytes.len() as u64).min(r) as usize,
                    None => bytes.len(),
                };
                let new_remaining = remaining.map(|r| r - take_len as u64);
                let out = if take_len == bytes.len() {
                    bytes
                } else {
                    bytes[..take_len].to_vec()
                };
                Some((Ok(out), (chunks, new_remaining)))
            }
        }
    });

    Body::from_stream(bounded)
}

// ---------------------------------------------------------------------
// ETag cache helpers.
// ---------------------------------------------------------------------

fn cache_lookup(key: &str, fresh_mtime: Option<Datetime>) -> Option<CacheEntry> {
    let mut cache = etag_cache().lock().ok()?;
    let entry = cache.get(key)?.clone();
    if mtime_matches(fresh_mtime, &entry) {
        Some(entry)
    } else {
        // Stale: remove so the next miss doesn't leave the old
        // etag lingering under an unchanged key.
        cache.pop(key);
        None
    }
}

fn cache_insert(key: String, entry: CacheEntry) {
    if let Ok(mut cache) = etag_cache().lock() {
        // LruCache::put both inserts and evicts the LRU entry if we're
        // at capacity, so we don't need a separate cap-and-evict pass.
        cache.put(key, entry);
    }
}

// ---------------------------------------------------------------------
// Conditional request handling.
// ---------------------------------------------------------------------

/// `If-None-Match: "abc", "def"` semantics: a comma-separated list of
/// (optionally weak-prefixed) etags plus the wildcard `*`. We match
/// case-sensitively on the quoted form and treat `W/"..."` as
/// equivalent to `"..."` for comparison purposes — this crate only
/// emits strong etags, but a client MAY prefix a stored strong etag
/// with `W/` when using it for If-None-Match without violating RFC.
fn inm_matches(header: &str, our_etag: &str) -> bool {
    for candidate in header.split(',') {
        let c = candidate.trim();
        if c == "*" {
            return true;
        }
        // Strip an optional `W/` weakness marker before comparing.
        let stripped = c.strip_prefix("W/").unwrap_or(c);
        if stripped == our_etag {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------
// Range parsing.
// ---------------------------------------------------------------------

/// Result of parsing a `Range` header. `Unsatisfiable` covers both
/// malformed syntax and syntactically valid ranges that fall outside
/// the file (e.g. `bytes=9999-99999` on a 10-byte file). In both cases
/// the response is 416.
enum RangeParse {
    /// inclusive-inclusive (start, end) in bytes.
    Ok(u64, u64),
    Unsatisfiable,
}

/// Parse a `Range` header for a single-range request. Accepts:
///
/// - `bytes=START-END`  — closed range (both bounds inclusive)
/// - `bytes=START-`     — suffix-open, end = file_size - 1
/// - `bytes=-N`         — last N bytes (`N` must be > 0)
///
/// Rejects anything else — including multi-range (`bytes=0-9,20-29`).
/// A multi-range client can still get its data via one request per
/// range; this is a deliberate scope cut (see README).
fn parse_range(header: &str, file_size: u64) -> RangeParse {
    let rest = match header.strip_prefix("bytes=") {
        Some(r) => r.trim(),
        None => return RangeParse::Unsatisfiable,
    };
    // Multi-range not supported.
    if rest.contains(',') {
        return RangeParse::Unsatisfiable;
    }
    let (start_s, end_s) = match rest.split_once('-') {
        Some(t) => t,
        None => return RangeParse::Unsatisfiable,
    };
    let start_s = start_s.trim();
    let end_s = end_s.trim();

    if start_s.is_empty() {
        // Suffix form `bytes=-N`. N must parse and be > 0.
        let n: u64 = match end_s.parse() {
            Ok(v) if v > 0 => v,
            _ => return RangeParse::Unsatisfiable,
        };
        if file_size == 0 {
            return RangeParse::Unsatisfiable;
        }
        let start = file_size.saturating_sub(n);
        return RangeParse::Ok(start, file_size - 1);
    }

    let start: u64 = match start_s.parse() {
        Ok(v) => v,
        Err(_) => return RangeParse::Unsatisfiable,
    };
    if start >= file_size {
        return RangeParse::Unsatisfiable;
    }
    let end: u64 = if end_s.is_empty() {
        file_size - 1
    } else {
        match end_s.parse::<u64>() {
            Ok(v) => v.min(file_size - 1),
            Err(_) => return RangeParse::Unsatisfiable,
        }
    };
    if end < start {
        return RangeParse::Unsatisfiable;
    }
    RangeParse::Ok(start, end)
}

// ---------------------------------------------------------------------
// Compression.
// ---------------------------------------------------------------------

/// Does the request's `Accept-Encoding` include gzip? Handles the
/// common comma-list form (`gzip, deflate, br`) and the case where
/// gzip is present but with a `q=0` weighting (which per RFC 7231
/// means "not acceptable" — we treat as absent).
fn accept_encoding_has_gzip(headers: &HeaderMap) -> bool {
    let Some(val) = headers.get("accept-encoding").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    for part in val.split(',') {
        let p = part.trim();
        let (name, params) = match p.split_once(';') {
            Some((n, rest)) => (n.trim(), rest.trim()),
            None => (p, ""),
        };
        if name.eq_ignore_ascii_case("gzip") || name == "*" {
            // Look for `q=0` (or `q=0.0`, etc). Anything else counts as accept.
            let mut accepted = true;
            for pp in params.split(';') {
                let pp = pp.trim();
                if let Some(q) = pp.strip_prefix("q=") {
                    if let Ok(v) = q.parse::<f32>() {
                        if v <= 0.0 {
                            accepted = false;
                        }
                    }
                }
            }
            if accepted {
                return true;
            }
        }
    }
    false
}

/// Is this MIME type worth gzipping? Text and structured-text formats
/// benefit; already-compressed formats (images, video, arbitrary
/// binary) do not, and gzip'ing them wastes CPU on both sides.
fn is_compressible(ctype: &str) -> bool {
    // Normalize on the mime portion only — strip a `; charset=...`
    // suffix if present.
    let base = ctype.split(';').next().unwrap_or(ctype).trim();
    if base.starts_with("text/") {
        return true;
    }
    matches!(
        base,
        "application/json"
            | "application/javascript"
            | "application/xml"
            | "application/xhtml+xml"
            | "image/svg+xml"
    )
}

/// gzip a byte buffer using flate2's pure-Rust `miniz_oxide` backend.
/// Default compression level — nothing exotic.
fn gzip_bytes(input: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut enc = flate2::write::GzEncoder::new(
        Vec::with_capacity(input.len() / 2),
        flate2::Compression::default(),
    );
    enc.write_all(input)?;
    enc.finish()
}

// ---------------------------------------------------------------------
// Response helpers.
// ---------------------------------------------------------------------

fn plain(status: StatusCode, body: String) -> Response {
    (status, [("content-type", "text/plain; charset=utf-8")], body).into_response()
}

fn not_found(path: &str) -> Response {
    plain(StatusCode::NOT_FOUND, format!("not found: {path}\n"))
}

/// 404 for the "no preopen matched this URL prefix" case. Body lists
/// the (normalized) guest names so the operator can eyeball whether
/// the request went to a component with the wrong `--preopen` set.
fn not_found_no_route(path: &str, guest_names: &[String]) -> Response {
    let names: Vec<String> = guest_names.iter().map(|n| normalize_guest_name(n)).collect();
    let body = format!(
        "not found: {path}\navailable preopens: {}\n",
        names.join(", ")
    );
    plain(StatusCode::NOT_FOUND, body)
}

// ---------------------------------------------------------------------
// Preopen routing — pure functions, unit-tested.
// ---------------------------------------------------------------------

/// Where a URL path landed after preopen routing.
#[derive(Debug, PartialEq, Eq)]
enum RouteResult {
    /// The URL matched a preopen. `index` is that preopen's position
    /// in the input slice; `remainder` is the URL path with the
    /// matched prefix stripped and any leading `/` removed — the
    /// exact shape `resolve_file` wants.
    Match { index: usize, remainder: String },
    /// No preopen matched. Caller turns this into a 404 whose body
    /// names the available preopens.
    NoMatch,
}

/// Normalize a preopen guest name so it always starts with `/` and
/// never has a trailing `/` (except when the name IS `/`). Handles
/// the two flavors of "root":
///
/// - `""` (empty) → `"/"`
/// - `"/"` → `"/"`
///
/// And the "no leading slash" case that wasi:filesystem hosts
/// sometimes hand back:
///
/// - `"www"` → `"/www"`
/// - `"www/"` → `"/www"`
fn normalize_guest_name(name: &str) -> String {
    if name.is_empty() {
        return "/".to_string();
    }
    let with_lead = if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/{name}")
    };
    // Trim trailing slashes unless the result would be empty (i.e. the
    // input was `/` itself — keep that as `/`).
    let trimmed = with_lead.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Does `url_path` sit under `prefix`? Either they're equal, or
/// `url_path` starts with `prefix` followed by `/`. Avoids allocating
/// a `format!("{prefix}/")` on every check.
fn path_under_prefix(url_path: &str, prefix: &str) -> bool {
    if url_path == prefix {
        return true;
    }
    match url_path.strip_prefix(prefix) {
        Some(rest) => rest.starts_with('/'),
        None => false,
    }
}

/// Route a URL path against a set of preopen guest names.
///
/// Rules (in order):
///
/// 1. Backward-compat root mount: if there's exactly one preopen and
///    its normalized guest name is `"/"`, every request routes to it.
///    This preserves the round-11 behavior for the common
///    `--preopen ./www:/` (or `--preopen ./www:` with empty guest
///    name) setup.
/// 2. Otherwise, longest-prefix match on normalized guest names.
///    - A guest name of `"/"` still matches everything but with match
///      length 0, so any more-specific prefix beats it.
///    - Ties (which shouldn't happen for distinct guest names) are
///      broken by input order (first wins).
/// 3. If nothing matches → `NoMatch`; caller returns 404.
fn route_preopen(url_path: &str, guest_names: &[String]) -> RouteResult {
    // Shortcut for the classic single-root-mount case.
    if guest_names.len() == 1 {
        let g = normalize_guest_name(&guest_names[0]);
        if g == "/" {
            let remainder = url_path.strip_prefix('/').unwrap_or(url_path).to_string();
            return RouteResult::Match { index: 0, remainder };
        }
    }

    // General longest-prefix match. Tracks (index, matched_len) of
    // the current best; strictly-greater beats it so we keep input
    // order on ties.
    let mut best: Option<(usize, usize)> = None;
    for (i, raw_name) in guest_names.iter().enumerate() {
        let g = normalize_guest_name(raw_name);
        let (matches, matched_len) = if g == "/" {
            // Root: matches everything, length 0.
            (true, 0)
        } else {
            (path_under_prefix(url_path, &g), g.len())
        };
        if matches {
            match best {
                Some((_, cur_len)) if matched_len <= cur_len => {}
                _ => best = Some((i, matched_len)),
            }
        }
    }

    match best {
        Some((index, matched_len)) => {
            // Strip the matched prefix (possibly length 0 for a root
            // mount) plus the separating `/`, if any.
            let after = &url_path[matched_len..];
            let remainder = after.strip_prefix('/').unwrap_or(after).to_string();
            RouteResult::Match { index, remainder }
        }
        None => RouteResult::NoMatch,
    }
}

// ---------------------------------------------------------------------
// Path sanitizer — pure function, unit-tested.
// ---------------------------------------------------------------------

/// Split a URL path into safe filesystem segments, rejecting anything
/// that would let a request escape the preopen or pick up a special
/// path component.
///
/// Rules:
///
/// - Leading `/` is stripped (URL paths start with it; wasi:filesystem
///   `open_at` takes a path RELATIVE to the descriptor).
/// - Empty segments (from `//` in the middle of a URL) are rejected —
///   they're ambiguous and browsers don't send them intentionally.
/// - `.` and `..` segments are rejected outright. Even though
///   wasi:filesystem's descriptor API is scoped to descendants of the
///   preopen (the capability system, not string checks, is the real
///   security boundary), rejecting these up front means we never even
///   attempt a `..` open — cleaner audit trail, and no reliance on
///   the specific host's `..`-handling behavior.
///
/// Everything else (Unicode, spaces, `%` after axum's URL decoding,
/// etc.) is passed through — the wasi:filesystem host decides what
/// filenames are legal on the underlying storage.
fn sanitize_url_path(url_path: &str) -> Result<Vec<&str>, &'static str> {
    let trimmed = url_path.strip_prefix('/').unwrap_or(url_path);
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for seg in trimmed.split('/') {
        match seg {
            "" => return Err("empty path segment (\"//\" in URL)"),
            "." | ".." => return Err("path segments must not be '.' or '..'"),
            s => out.push(s),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Unit tests — pure functions only. wasi:filesystem operations against
// a real preopen aren't exercisable in `cargo test` on the host
// (no preopen exists), so file-read tests live in demos/static-site.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_path_is_empty_segment_list() {
        // The root URL `/` sanitizes to an empty Vec, which the
        // handler treats as the "serve index.html" case.
        assert_eq!(sanitize_url_path("/").unwrap(), Vec::<&str>::new());
    }

    #[test]
    fn empty_input_is_empty_segment_list() {
        // Defensive — axum will always give us at least `/`, but a
        // bare "" shouldn't panic or under-flow.
        assert_eq!(sanitize_url_path("").unwrap(), Vec::<&str>::new());
    }

    #[test]
    fn simple_path_splits_into_segments() {
        assert_eq!(
            sanitize_url_path("/foo/bar.html").unwrap(),
            vec!["foo", "bar.html"]
        );
    }

    #[test]
    fn trailing_slash_produces_empty_final_segment_error() {
        // `foo/` splits into ["foo", ""] — we treat the empty tail as
        // ambiguous. The handler surfaces this as 400 rather than
        // trying to guess whether the user meant `foo` or
        // `foo/index.html`; a real deployment would 301 to
        // `/foo/` -> `/foo/`, but that's out of scope.
        let e = sanitize_url_path("/foo/").unwrap_err();
        assert!(e.contains("empty path segment"), "got: {e}");
    }

    #[test]
    fn dot_segment_rejected() {
        // A single `.` segment resolves to "current directory" — never
        // what a static-file URL means, so reject it up front rather
        // than pass it into the wasi:filesystem `open_at`.
        let e = sanitize_url_path("/./index.html").unwrap_err();
        assert!(e.contains("'.' or '..'"), "got: {e}");
    }

    #[test]
    fn dotdot_segment_rejected() {
        // The classic "traversal attempt" case — must fail before we
        // ever call `open_at`. The wasi:filesystem host would reject
        // it too, but doing the reject here is defense-in-depth.
        let e = sanitize_url_path("/../etc/passwd").unwrap_err();
        assert!(e.contains("'.' or '..'"), "got: {e}");
    }

    #[test]
    fn dotdot_in_middle_rejected() {
        // `/a/../b` — the guest would resolve to `b`, which is inside
        // the preopen and thus "safe" — but we reject any `..` for
        // the same audit-trail reason.
        let e = sanitize_url_path("/a/../b").unwrap_err();
        assert!(e.contains("'.' or '..'"), "got: {e}");
    }

    #[test]
    fn double_slash_in_middle_rejected() {
        let e = sanitize_url_path("/a//b").unwrap_err();
        assert!(e.contains("empty path segment"), "got: {e}");
    }

    #[test]
    fn unicode_segment_kept() {
        // No opinion on encoding at this layer — filenames with
        // non-ASCII bytes pass through to wasi:filesystem, which
        // decides whether the underlying storage supports them.
        assert_eq!(
            sanitize_url_path("/héllo/wörld.txt").unwrap(),
            vec!["héllo", "wörld.txt"]
        );
    }

    #[test]
    fn mime_lookup_html() {
        let ct = mime_guess::from_path("index.html")
            .first_or_octet_stream()
            .to_string();
        assert!(ct.starts_with("text/html"), "got: {ct}");
    }

    #[test]
    fn mime_lookup_css() {
        let ct = mime_guess::from_path("style.css")
            .first_or_octet_stream()
            .to_string();
        assert!(ct.starts_with("text/css"), "got: {ct}");
    }

    #[test]
    fn mime_lookup_png() {
        let ct = mime_guess::from_path("pixel.png")
            .first_or_octet_stream()
            .to_string();
        assert_eq!(ct, "image/png");
    }

    #[test]
    fn mime_lookup_unknown_ext_is_octet_stream() {
        // A filename with no recognizable extension falls back to
        // `application/octet-stream` — the standard "just bytes"
        // content type. Users get their file, just without a helpful
        // hint to the browser.
        let ct = mime_guess::from_path("data.zzznope")
            .first_or_octet_stream()
            .to_string();
        assert_eq!(ct, "application/octet-stream");
    }

    // ---- Range parsing --------------------------------------------------

    fn ok_range(s: &str, size: u64) -> (u64, u64) {
        match parse_range(s, size) {
            RangeParse::Ok(a, b) => (a, b),
            RangeParse::Unsatisfiable => panic!("expected Ok, got Unsatisfiable for {s:?}"),
        }
    }

    fn bad_range(s: &str, size: u64) {
        match parse_range(s, size) {
            RangeParse::Unsatisfiable => {}
            RangeParse::Ok(a, b) => panic!("expected Unsatisfiable for {s:?}, got ({a},{b})"),
        }
    }

    #[test]
    fn range_closed() {
        assert_eq!(ok_range("bytes=0-9", 100), (0, 9));
        assert_eq!(ok_range("bytes=10-19", 100), (10, 19));
    }

    #[test]
    fn range_open_end_clamps_to_file_size() {
        // `bytes=90-` on a 100-byte file → last 10 bytes.
        assert_eq!(ok_range("bytes=90-", 100), (90, 99));
    }

    #[test]
    fn range_end_beyond_file_clamped() {
        // A request past EOF is still satisfiable per RFC 7233
        // if the start is within the file — clamp the end.
        assert_eq!(ok_range("bytes=0-9999", 100), (0, 99));
    }

    #[test]
    fn range_suffix() {
        // `bytes=-10` → last 10 bytes.
        assert_eq!(ok_range("bytes=-10", 100), (90, 99));
        // Suffix bigger than the file → whole file (RFC 7233 §2.1).
        assert_eq!(ok_range("bytes=-200", 100), (0, 99));
    }

    #[test]
    fn range_start_past_eof_is_unsatisfiable() {
        // Start at or past file size → 416.
        bad_range("bytes=100-", 100);
        bad_range("bytes=101-200", 100);
    }

    #[test]
    fn range_end_before_start_is_unsatisfiable() {
        bad_range("bytes=10-5", 100);
    }

    #[test]
    fn range_missing_bytes_prefix_is_unsatisfiable() {
        bad_range("0-9", 100);
        bad_range("items=0-9", 100);
    }

    #[test]
    fn range_garbage_is_unsatisfiable() {
        bad_range("bytes=cheese", 100);
        bad_range("bytes=abc-def", 100);
        bad_range("bytes=-", 100);
        bad_range("bytes=-0", 100);
    }

    #[test]
    fn range_multi_is_unsatisfiable_here() {
        // Deliberate scope cut — a multi-range request would need
        // `multipart/byteranges`, which we haven't implemented.
        bad_range("bytes=0-9,20-29", 100);
    }

    // ---- If-None-Match --------------------------------------------------

    #[test]
    fn inm_single_match() {
        assert!(inm_matches("\"abc\"", "\"abc\""));
    }

    #[test]
    fn inm_no_match() {
        assert!(!inm_matches("\"abc\"", "\"xyz\""));
    }

    #[test]
    fn inm_list_match() {
        assert!(inm_matches("\"a\", \"b\", \"c\"", "\"b\""));
    }

    #[test]
    fn inm_wildcard() {
        assert!(inm_matches("*", "\"anything\""));
    }

    #[test]
    fn inm_weak_prefix_matches_strong() {
        // A client is allowed to send back `W/"..."` even for a
        // strong etag; per RFC we compare after stripping W/.
        assert!(inm_matches("W/\"abc\"", "\"abc\""));
    }

    // ---- Accept-Encoding / compressibility -----------------------------

    fn hm(name: &str, value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            value.parse().unwrap(),
        );
        h
    }

    #[test]
    fn accept_encoding_gzip_simple() {
        assert!(accept_encoding_has_gzip(&hm("accept-encoding", "gzip")));
    }

    #[test]
    fn accept_encoding_gzip_in_list() {
        assert!(accept_encoding_has_gzip(&hm(
            "accept-encoding",
            "br, gzip, deflate"
        )));
    }

    #[test]
    fn accept_encoding_gzip_absent() {
        assert!(!accept_encoding_has_gzip(&hm(
            "accept-encoding",
            "br, deflate"
        )));
    }

    #[test]
    fn accept_encoding_gzip_q_zero_rejected() {
        // `q=0` per RFC 7231 means "explicitly refused" — do not gzip.
        assert!(!accept_encoding_has_gzip(&hm(
            "accept-encoding",
            "gzip;q=0"
        )));
    }

    #[test]
    fn accept_encoding_missing_header() {
        assert!(!accept_encoding_has_gzip(&HeaderMap::new()));
    }

    #[test]
    fn compressible_text_types() {
        assert!(is_compressible("text/html"));
        assert!(is_compressible("text/css"));
        assert!(is_compressible("text/plain; charset=utf-8"));
        assert!(is_compressible("application/json"));
        assert!(is_compressible("application/javascript"));
        assert!(is_compressible("application/xml"));
        assert!(is_compressible("image/svg+xml"));
    }

    #[test]
    fn not_compressible_binary_types() {
        assert!(!is_compressible("image/png"));
        assert!(!is_compressible("image/jpeg"));
        assert!(!is_compressible("video/mp4"));
        assert!(!is_compressible("application/octet-stream"));
        assert!(!is_compressible("application/pdf"));
    }

    // ---- gzip round trip -----------------------------------------------

    // ---- Preopen routing -----------------------------------------------

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn match_of(url: &str, g: &[&str]) -> (usize, String) {
        match route_preopen(url, &names(g)) {
            RouteResult::Match { index, remainder } => (index, remainder),
            RouteResult::NoMatch => panic!("expected match for {url:?} against {g:?}"),
        }
    }

    fn no_match(url: &str, g: &[&str]) {
        match route_preopen(url, &names(g)) {
            RouteResult::NoMatch => {}
            RouteResult::Match { index, remainder } => panic!(
                "expected NoMatch for {url:?} against {g:?}, got (index={index}, remainder={remainder:?})"
            ),
        }
    }

    #[test]
    fn normalize_guest_name_empty_is_root() {
        // Empty guest name is a special "root mount" shorthand — some
        // hosts hand it back that way when the user passed
        // `--preopen ./www:` (guest half empty).
        assert_eq!(normalize_guest_name(""), "/");
    }

    #[test]
    fn normalize_guest_name_root_stays_root() {
        assert_eq!(normalize_guest_name("/"), "/");
    }

    #[test]
    fn normalize_guest_name_prepends_leading_slash() {
        // wasi:filesystem preopens sometimes come back without a
        // leading slash — we normalize before routing so the URL-path
        // comparison lines up.
        assert_eq!(normalize_guest_name("www"), "/www");
        assert_eq!(normalize_guest_name("api/docs"), "/api/docs");
    }

    #[test]
    fn normalize_guest_name_strips_trailing_slash() {
        assert_eq!(normalize_guest_name("/www/"), "/www");
        assert_eq!(normalize_guest_name("www/"), "/www");
    }

    #[test]
    fn route_single_root_mount_matches_any_path() {
        // Round-11 compat: `--preopen ...:/` → every URL routes to
        // preopen 0 with the leading `/` stripped.
        assert_eq!(match_of("/", &["/"]), (0, "".to_string()));
        assert_eq!(match_of("/index.html", &["/"]), (0, "index.html".to_string()));
        assert_eq!(
            match_of("/nested/deep.html", &["/"]),
            (0, "nested/deep.html".to_string())
        );
    }

    #[test]
    fn route_single_empty_guest_matches_any_path() {
        // Empty guest name normalizes to `/`, so same compat behavior.
        assert_eq!(match_of("/index.html", &[""]), (0, "index.html".to_string()));
    }

    #[test]
    fn route_single_non_root_preopen_requires_prefix() {
        // A single preopen with a non-root guest name is NOT a
        // catch-all — routing only matches paths under the prefix.
        assert_eq!(
            match_of("/www/index.html", &["/www"]),
            (0, "index.html".to_string())
        );
        no_match("/index.html", &["/www"]);
        no_match("/wwwother/x", &["/www"]);
    }

    #[test]
    fn route_disjoint_prefixes() {
        let g = &["/www", "/docs"];
        assert_eq!(match_of("/www/index.html", g), (0, "index.html".to_string()));
        assert_eq!(match_of("/docs/readme.html", g), (1, "readme.html".to_string()));
    }

    #[test]
    fn route_exact_prefix_match_yields_empty_remainder() {
        // `/www` on its own (no trailing slash) matches the preopen
        // exactly. The remainder is empty, which resolve_file turns
        // into an index.html lookup at the preopen root.
        assert_eq!(match_of("/www", &["/www"]), (0, "".to_string()));
    }

    #[test]
    fn route_longest_prefix_wins() {
        // `/api/docs` and `/api` both nominally match `/api/docs/x`,
        // but longest-prefix must win → index 1 with remainder `x`.
        let g = &["/api", "/api/docs"];
        assert_eq!(match_of("/api/docs/x", g), (1, "x".to_string()));
        // For a URL that only matches `/api`, we still get `/api`.
        assert_eq!(match_of("/api/other", g), (0, "other".to_string()));
    }

    #[test]
    fn route_root_in_multi_preopen_is_catchall() {
        // With multiple preopens, `/` acts as the fallback catch-all.
        // Anything specific still wins over it.
        let g = &["/", "/www"];
        assert_eq!(match_of("/www/x.html", g), (1, "x.html".to_string()));
        assert_eq!(match_of("/other/x.html", g), (0, "other/x.html".to_string()));
        assert_eq!(match_of("/", g), (0, "".to_string()));
    }

    #[test]
    fn route_guest_without_leading_slash_still_matches() {
        // Preopens sometimes come back as `www` — must still match
        // URL paths of the form `/www/...`.
        assert_eq!(
            match_of("/www/index.html", &["www"]),
            (0, "index.html".to_string())
        );
    }

    #[test]
    fn route_no_match_produces_nomatch_sentinel() {
        // Nothing to route → caller turns this into 404.
        no_match("/nowhere", &["/www", "/docs"]);
        no_match("/", &["/www", "/docs"]);
    }

    #[test]
    fn route_prefix_boundary_is_slash_only() {
        // Guard against the naïve `starts_with` bug: `/www` must NOT
        // match `/wwwsomething`.
        no_match("/wwwsomething", &["/www"]);
        no_match("/wwwsomething/x", &["/www"]);
    }

    #[test]
    fn gzip_round_trips_via_flate2_decoder() {
        // Sanity check that we're producing real gzip that a decoder
        // can turn back into the input. Uses flate2's decoder in the
        // test build (dev-target = host) so we don't need a
        // wasm-side round trip here.
        use std::io::Read;
        let src = b"hello world hello world hello world";
        let gz = gzip_bytes(src).unwrap();
        // gzip magic: 1f 8b at the start.
        assert_eq!(&gz[..2], &[0x1f, 0x8b]);
        let mut dec = flate2::read::GzDecoder::new(&gz[..]);
        let mut out = Vec::new();
        dec.read_to_end(&mut out).unwrap();
        assert_eq!(out, src);
    }
}
