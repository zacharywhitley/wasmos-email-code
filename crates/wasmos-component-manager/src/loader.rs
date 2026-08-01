//! Native-lane loader.
//!
//! Slice A shipped a fabricating stub — [`load_into_registry`] —
//! that assigned a UUIDv7 and stored caller-supplied metadata
//! verbatim without touching wasmtime. Slice B (ADR-0010 §Rollout
//! step 3) upgrades the mainline `load` procedure to actually
//! resolve the caller's source, compile it with
//! `wasmtime::component::Component::from_binary`, and record the
//! sha256 + byte size on the [`ComponentRecord`] so `list()` rows
//! carry the digest ADR-0010 §The procedure catalog specifies.
//!
//! What Slice B does NOT do:
//!
//! - **Instantiation.** `instantiate` still fabricates an instance
//!   id and never touches the compiled `Component`. Slice C wires
//!   the `HostComponentLinker` path.
//! - **Lane selection.** Every real load is tagged
//!   [`LaneHint::Native`] — Slice B is the native lane only. The
//!   WasmCM lane arrives with Slice D and will set
//!   [`LaneHint::WasmCm`] here.
//! - **`start`.** The `start` procedure is workflow-class and its
//!   Slice-A fabrication path is preserved via
//!   [`load_into_registry`]; Slice E rewires `start` on the
//!   workflow substrate.
//!
//! The two entry points (fabricating [`load_into_registry`], real
//! [`load`]) coexist rather than being unified so `start`'s
//! synthetic-workflow shape stays green through Slice B — the two
//! diverge only in whether they touch wasmtime.

use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use wasmtime::component::Component;
use wasmtime::Engine;

use crate::registry::{Compiled, ComponentRecord, LaneHint, Registry};

/// Load-time result: the fabricated component id + the record that
/// went into the registry. `procedures.rs` returns the id; the
/// caller-visible record is exposed for tests and future audit logs.
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    /// UUIDv7 handle assigned by the loader.
    pub component_id: Uuid,
    /// The record inserted into the registry.
    pub record: ComponentRecord,
}

/// A compiled component plus the bytes-derived metadata `list()`
/// publishes. Held in [`ComponentRecord`] via [`Compiled`] so the
/// same `Arc<Component>` reaches Slice-C `instantiate` without a
/// second parse.
#[derive(Clone)]
pub struct CompiledComponent {
    /// The parsed + validated component. `Arc` so `instantiate`
    /// can hold its own reference without a defensive clone of
    /// the whole record.
    pub component: Arc<Component>,
    /// SHA-256 of the resolved bytes. Raw digest — the
    /// registry stores it hex-encoded on the record.
    pub sha256: [u8; 32],
    /// Byte length of the resolved bytes. `u64` to match the
    /// `list()` row shape.
    pub size: u64,
}

impl std::fmt::Debug for CompiledComponent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledComponent")
            .field("component", &"<wasmtime::component::Component>")
            .field("sha256", &hex_encode(&self.sha256))
            .field("size", &self.size)
            .finish()
    }
}

/// Failure modes the loader surfaces. `procedures.rs` maps every
/// variant to [`wasmos_sql_types::procedures::ProcedureError::InvalidArgument`]
/// today — the split exists so future slices can widen error
/// mapping (e.g. `Io` → provider-level retryable) without churning
/// the loader signature.
#[derive(Debug, thiserror::Error)]
pub enum LoaderError {
    /// The `source` string is neither an existing filesystem path
    /// nor a valid base64 blob.
    #[error("source: {0}")]
    InvalidSource(String),
    /// The `source` resolved to a filesystem path but reading it
    /// failed.
    #[error("read {path}: {source}")]
    Io {
        /// The path that failed to read.
        path: String,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// `wasmtime::component::Component::from_binary` rejected the
    /// resolved bytes.
    #[error("compile: {0}")]
    Compile(String),
}

/// Resolve the `source` string into raw component bytes.
///
/// Slice-B heuristic (path-first, base64-fallback), documented so
/// callers can predict which branch a given input lands on:
///
/// 1. If `Path::new(source).is_file()` — the source is treated as
///    a filesystem path and read via [`std::fs::read`]. A directory
///    or non-existent path skips this branch.
/// 2. Otherwise the source is decoded as standard-alphabet base64
///    (`RFC 4648 §4`). Failure to decode surfaces as
///    [`LoaderError::InvalidSource`].
///
/// The heuristic is deliberately not the ADR-0010 JSON envelope
/// (`{"bytes": "<b64>"} | {"path": "<abs>"} | {"cas": "<digest>"}`).
/// The typed envelope is a Slice-C+ concern that couples the
/// procedure argument shape to a full source-type enum; keeping
/// the Slice-B loader on a heuristic lets `bytes-or-path` stay
/// on the opaque-string convention `parameter_type` uses today
/// (see `provider::build_definitions`).
///
/// A base64 string that also happens to name an existing file
/// resolves as the file — this is the intentional fixed-priority
/// resolution and is called out in the crate-level docs.
///
/// # Errors
///
/// - [`LoaderError::Io`] when the path branch is taken but the
///   read fails.
/// - [`LoaderError::InvalidSource`] when neither branch succeeds
///   (not a path, not base64).
pub fn resolve_source(source: &str) -> Result<Vec<u8>, LoaderError> {
    let path = Path::new(source);
    if path.is_file() {
        return std::fs::read(path).map_err(|source_err| LoaderError::Io {
            path: source.to_string(),
            source: source_err,
        });
    }
    base64::engine::general_purpose::STANDARD
        .decode(source)
        .map_err(|e| {
            LoaderError::InvalidSource(format!(
                "not an existing file path and not valid base64 (RFC 4648 §4): {e}"
            ))
        })
}

/// Compile a byte slice into a [`CompiledComponent`], computing the
/// sha256 + size at the same time.
///
/// The digest is computed from the exact input bytes rather than
/// re-serializing the compiled component — this way `list()` shows
/// the digest a caller can verify against the source they handed
/// in, not a wasmtime-internal canonicalized form.
///
/// # Errors
///
/// [`LoaderError::Compile`] wrapping the wasmtime error when the
/// bytes fail component-model validation.
pub fn compile_component(
    engine: &Engine,
    bytes: &[u8],
) -> Result<CompiledComponent, LoaderError> {
    let component = Component::from_binary(engine, bytes)
        .map_err(|e| LoaderError::Compile(format!("{e:#}")))?;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let sha256: [u8; 32] = hasher.finalize().into();
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    Ok(CompiledComponent {
        component: Arc::new(component),
        sha256,
        size,
    })
}

/// The Slice-B `load` path: resolve → compile → insert.
///
/// End-to-end contract:
///
/// 1. Resolve `source_envelope` to bytes per [`resolve_source`].
/// 2. Compile the bytes into a [`CompiledComponent`] via
///    [`compile_component`].
/// 3. Insert a [`ComponentRecord`] carrying the compiled artifact,
///    hex-encoded sha256, byte size, and [`LaneHint::Native`].
/// 4. Return the fabricated UUIDv7 handle plus a clone of the
///    inserted record for tests / audit consumers.
///
/// The fabricated-handle Slice-A path ([`load_into_registry`])
/// remains alongside for `start`, which is workflow-shape and
/// deliberately non-wasmtime through Slice B (Slice E rewires it).
///
/// # Errors
///
/// Any [`LoaderError`] surfaces verbatim; the caller
/// (`procedures::handle_load`) maps to `ProcedureError`.
pub fn load(
    registry: &mut Registry,
    engine: &Engine,
    name: String,
    source_envelope: String,
    provenance: String,
    principal: String,
) -> Result<LoadOutcome, LoaderError> {
    let bytes = resolve_source(&source_envelope)?;
    let compiled = compile_component(engine, &bytes)?;
    let component_id = Uuid::now_v7();
    let record = ComponentRecord {
        id: component_id,
        name,
        source_envelope,
        provenance,
        sha256: hex_encode(&compiled.sha256),
        size: compiled.size,
        loaded_at_ns: wall_clock_ns(),
        principal,
        lane: LaneHint::Native,
        compiled: Some(Compiled(compiled.component.clone())),
    };
    registry.insert_component(record.clone());
    Ok(LoadOutcome {
        component_id,
        record,
    })
}

/// Insert a fabricated component record into `registry` and return
/// the assigned handle + a clone of the stored record.
///
/// Slice-A stub. Retained through Slice B for the `start`
/// procedure (workflow-class; Slice E rewires it) and for tests
/// that assert the fabricated shape. `sha256` stays empty and
/// `size` stays zero — the caller has to know the record is a
/// stub, not a real compile.
pub fn load_into_registry(
    registry: &mut Registry,
    name: String,
    source_envelope: String,
    provenance: String,
    principal: String,
) -> LoadOutcome {
    let component_id = Uuid::now_v7();
    let loaded_at_ns = wall_clock_ns();
    let record = ComponentRecord {
        id: component_id,
        name,
        source_envelope,
        provenance,
        sha256: String::new(),
        size: 0,
        loaded_at_ns,
        principal,
        lane: LaneHint::Unresolved,
        compiled: None,
    };
    registry.insert_component(record.clone());
    LoadOutcome {
        component_id,
        record,
    }
}

/// Wall-clock nanoseconds since Unix epoch. `SystemTime::now()`
/// pre-1970 wraps to 0 (`duration_since` fails); non-monotonic
/// clock jumps are the caller's problem — audit records already
/// carry the correlation id for ordering purposes.
fn wall_clock_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Lowercase hex encoding for the sha256 digest. Inlined rather
/// than pulling in the `hex` crate — the input is always 32
/// bytes and the loop is trivially auditable.
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimum viable component — just the component-model
    /// preamble. `wat::parse_str("(component)")` is stable across
    /// wat 1.x and produces bytes `Component::from_binary`
    /// accepts.
    fn tiny_component_bytes() -> Vec<u8> {
        wat::parse_str("(component)").expect("wat parses empty component")
    }

    fn test_engine() -> Engine {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        Engine::new(&cfg).expect("engine")
    }

    #[test]
    fn load_into_registry_assigns_unique_uuids() {
        // Legacy Slice-A stub path — still used by `start`.
        let mut r = Registry::new();
        let a = load_into_registry(
            &mut r,
            "a".into(),
            "{}".into(),
            "{}".into(),
            "p".into(),
        );
        let b = load_into_registry(
            &mut r,
            "b".into(),
            "{}".into(),
            "{}".into(),
            "p".into(),
        );
        assert_ne!(a.component_id, b.component_id);
        assert_eq!(r.component_count(), 2);
        // Slice-A stub records leave sha256 empty.
        assert!(a.record.sha256.is_empty());
        assert_eq!(a.record.size, 0);
        assert_eq!(a.record.lane, LaneHint::Unresolved);
        assert!(a.record.compiled.is_none());
    }

    #[test]
    fn load_into_registry_stores_caller_metadata_verbatim() {
        // Legacy Slice-A stub path — records the metadata but
        // does not touch wasmtime; used only by `start` today.
        let mut r = Registry::new();
        let out = load_into_registry(
            &mut r,
            "my-name".into(),
            r#"{"path":"/opt/foo.wasm"}"#.into(),
            r#"{"signer":"alice"}"#.into(),
            "principal-x".into(),
        );
        assert_eq!(out.record.name, "my-name");
        assert_eq!(out.record.source_envelope, r#"{"path":"/opt/foo.wasm"}"#);
        assert_eq!(out.record.provenance, r#"{"signer":"alice"}"#);
        assert_eq!(out.record.principal, "principal-x");
        assert_eq!(out.record.sha256, "");
        assert_eq!(out.record.size, 0);
        assert_eq!(out.record.lane, LaneHint::Unresolved);
    }

    #[test]
    fn compile_component_populates_sha256_and_size() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let compiled =
            compile_component(&engine, &bytes).expect("empty component parses");
        assert_eq!(compiled.size, bytes.len() as u64);
        // sha256 of the exact input bytes is deterministic.
        let mut h = Sha256::new();
        h.update(&bytes);
        let expected: [u8; 32] = h.finalize().into();
        assert_eq!(compiled.sha256, expected);
    }

    #[test]
    fn compile_component_deterministic_hash() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let a = compile_component(&engine, &bytes).unwrap();
        let b = compile_component(&engine, &bytes).unwrap();
        // Same bytes → same hash. Compiled artifact objects are
        // distinct `Arc`s but the digest is a pure function of
        // the input.
        assert_eq!(a.sha256, b.sha256);
        assert_eq!(a.size, b.size);
    }

    #[test]
    fn compile_component_rejects_garbage() {
        let engine = test_engine();
        let err = compile_component(&engine, &[0x00, 0x01, 0x02])
            .expect_err("3-byte garbage cannot be a component");
        assert!(matches!(err, LoaderError::Compile(_)), "{err:?}");
    }

    #[test]
    fn resolve_source_reads_existing_path() {
        // Write a tiny file to the OS temp dir, read it back
        // through the loader path branch.
        let mut p = std::env::temp_dir();
        p.push(format!(
            "wasmos-component-manager-loader-{}.bin",
            std::process::id()
        ));
        std::fs::write(&p, b"hello-bytes").expect("write fixture");
        let out = resolve_source(p.to_str().unwrap()).expect("resolve");
        assert_eq!(out, b"hello-bytes");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn resolve_source_falls_back_to_base64() {
        let raw = [0x11u8, 0x22, 0x33, 0x44];
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        let out = resolve_source(&b64).expect("base64");
        assert_eq!(out, raw);
    }

    #[test]
    fn resolve_source_rejects_non_path_non_base64() {
        // `{}` — contains `{` which is NOT in the standard base64
        // alphabet and does not exist as a file.
        let err = resolve_source("{}").expect_err("must reject");
        assert!(matches!(err, LoaderError::InvalidSource(_)), "{err:?}");
    }

    #[test]
    fn load_populates_record_with_real_component() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r = Registry::new();
        let out = load(
            &mut r,
            &engine,
            "demo".into(),
            b64,
            "{}".into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out.record.size, bytes.len() as u64);
        assert_eq!(out.record.sha256.len(), 64, "sha256 hex is 64 chars");
        assert!(
            out.record.sha256.chars().all(|c| c.is_ascii_hexdigit()),
            "hex only: {}",
            out.record.sha256
        );
        assert_eq!(out.record.lane, LaneHint::Native);
        assert!(out.record.compiled.is_some());
        assert_eq!(r.component_count(), 1);
    }

    #[test]
    fn load_bad_bytes_returns_compile_error() {
        let engine = test_engine();
        let b64 =
            base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
        let mut r = Registry::new();
        let err =
            load(&mut r, &engine, "bad".into(), b64, "{}".into(), "p".into())
                .expect_err("garbage must not compile");
        assert!(matches!(err, LoaderError::Compile(_)), "{err:?}");
        // Failed load must not leave a partial record behind.
        assert_eq!(r.component_count(), 0);
    }

    #[test]
    fn load_via_path_source_matches_bytes_source() {
        // Same component bytes reached two ways — via a filesystem
        // path and via a base64 envelope — should produce the same
        // sha256 + size on the resulting record.
        let engine = test_engine();
        let bytes = tiny_component_bytes();

        // Path branch.
        let mut p = std::env::temp_dir();
        p.push(format!(
            "wasmos-cm-loader-path-{}.component.wasm",
            std::process::id()
        ));
        std::fs::write(&p, &bytes).expect("write fixture");
        let mut r_path = Registry::new();
        let via_path = load(
            &mut r_path,
            &engine,
            "via-path".into(),
            p.to_str().unwrap().to_string(),
            "{}".into(),
            "p".into(),
        )
        .expect("load path");
        let _ = std::fs::remove_file(&p);

        // Base64 branch.
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r_b64 = Registry::new();
        let via_b64 = load(
            &mut r_b64,
            &engine,
            "via-b64".into(),
            b64,
            "{}".into(),
            "p".into(),
        )
        .expect("load b64");

        assert_eq!(via_path.record.sha256, via_b64.record.sha256);
        assert_eq!(via_path.record.size, via_b64.record.size);
    }
}
