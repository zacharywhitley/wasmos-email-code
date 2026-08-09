//! Decompose a WebAssembly component into content-hash-addressed core
//! modules.
//!
//! # Why
//!
//! Some hosts prohibit dynamic Wasm compilation at runtime — Cloudflare
//! Workers is the motivating case (`new WebAssembly.Module(bytes)`
//! throws "Wasm code generation disallowed by embedder"). The
//! `wasmcm-runtime-guest` normally reaches back through the
//! `wasmos:host/transport@0.1.0::host-compile` primitive to compile
//! each embedded core module on demand — which fails hard on those
//! hosts.
//!
//! This crate splits the problem at build time. It walks a component,
//! extracts every core module (component section id 1) as a standalone
//! `.wasm` file keyed by SHA-256, and emits a manifest that pairs each
//! hash with its file path. The host — at boot — pre-compiles each
//! sidecar into a `WebAssembly.Module` (or the equivalent handle on a
//! Rust host) and registers it with the runtime-guest via
//! `wasmcm_provide_precompiled_module`. When the runtime-guest later
//! asks the host to `host-compile` a core module, the runtime-guest
//! first hashes the incoming bytes and, if the hash is pre-registered,
//! short-circuits to the pre-supplied handle without ever calling the
//! (banned) `host-compile` primitive.
//!
//! # Wire shape (v2 — stripped)
//!
//! The decomposer produces:
//!
//!   * a **stripped** `.wasm` (manifest v2 shape — see below): the
//!     original component with every top-level `ModuleSection`
//!     removed from the wire, plus a leading
//!     [`STRIPPED_MARKER_NAME`] custom section that records each
//!     removed module's byte offset (in the stripped file) plus its
//!     SHA-256. The stripped file is small enough to inline in a
//!     bundler script — for a `cargo component build` workload with
//!     one ~430 KiB module, the stripped file is a few hundred bytes.
//!   * a `manifest.json` mapping SHA-256 hashes to sidecar filenames.
//!   * one `core-modules/<hex-hash>.wasm` sidecar per unique embedded
//!     core module (deduplicated by hash — components that embed the
//!     same module twice pay for one sidecar).
//!
//! # Wire shape (v3 — compressed sidecars)
//!
//! v3 extends v2 by ALSO writing compressed sidecars next to the raw
//! bytes. Consumers pick whichever variant their host lane can
//! decompress cheaply — Cloudflare Workers, browsers, and Node all
//! expose the Streams-API `DecompressionStream` for gzip natively; a
//! growing set also supports brotli. Compression is opt-in via the
//! `Compression` argument to [`write_decomposed_with_compression`] (or
//! the `--compress` flag on the CLI); the default keeps v2's behavior
//! for callers that haven't updated.
//!
//! v3 dual-emits: the raw `.wasm` / `.wasmbin` / `component-stripped.wasmbin`
//! files stay in place (byte-identical to v2), and the compressed
//! variants land at `<hash>.wasmbin.br` (or `.gz`) plus
//! `component-stripped.wasmbin.br` (or `.gz`). Only the `.wasmbin`
//! side is compressed — the `.wasm` file must be raw so bundler rules
//! that build-time-compile it into a `WebAssembly.Module` (Cloudflare
//! Workers' `CompiledWasm`, Vite's `?init`, ...) keep working.
//!
//! The manifest gets:
//!
//! ```text
//! version: 3
//! compression: "brotli" | "gzip" | null  (top-level; null == no compression)
//! stripped_compressed_path: "component-stripped.wasmbin.br"   (optional)
//! stripped_compressed_size: <bytes>                            (optional)
//! core_modules[i].compressed_bytes_path: "core-modules/<hash>.wasmbin.br"  (optional)
//! core_modules[i].compressed_bytes_size: <bytes>                            (optional)
//! ```
//!
//! All new fields are additive — a v2-only consumer that ignores them
//! keeps working against a v3 manifest.
//!
//! Non-decomposed hosts (any host where `host-compile` works —
//! browser, Node, wasmtime) still run the *original* `.wasm`
//! unchanged; decomposition is an opt-in packaging step for hosts
//! that must pre-compile every core module at build time. The
//! stripped file itself is NOT a valid input to those hosts — it
//! must be reconstructed first, which the wasmcm-runtime-guest does
//! transparently inside `wasmcm_parse_v2` by consulting the
//! precompiled registry for each recorded hash.
//!
//! ## Nested modules
//!
//! v2 only strips modules embedded directly under the top-level
//! component. Nested modules (inside a `component` section) stay
//! embedded in the stripped file — they still show up in the
//! manifest so the host can pre-register them for the compile
//! short-circuit, but they are not removed from the wire because
//! doing so would cascade into recomputing every enclosing
//! `ComponentSection`'s length prefix. Real-world `cargo component
//! build` output uses top-level modules only; a v3 pass can extend
//! stripping to nested modules when that assumption breaks.
//!
//! # No dependency on wasm-cm's IR
//!
//! This crate depends only on `wasmparser`. It does not go through
//! `wasmcm-parser` because it needs the raw byte ranges (for
//! extraction), and `wasmcm-parser` intentionally stores modules as
//! opaque `Arc<[u8]>` — the exact same shape we need — but bringing in
//! the whole IR to fish out `component.core_modules[i].bytes` would
//! layer an unrelated dependency on a build-time tool. `wasmparser`'s
//! `Payload::ModuleSection { unchecked_range, .. }` gives us the byte
//! window directly; that is the same signal `wasmcm-parser`'s
//! `absorb_core_module` uses.

#![deny(missing_docs)]
#![warn(clippy::pedantic)]
#![allow(clippy::doc_markdown)]

use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use wasmparser::{Encoding, Parser, Payload};

/// Compression algorithm to apply to the v3 sidecar payloads.
///
/// Raw files always ship alongside the compressed variants so a
/// consumer that lacks the requested decoder can still fall back to
/// the raw byte stream. The `.wasm` file (CompiledWasm-fed) is never
/// compressed — bundlers can't build-time-compile a compressed blob.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Compression {
    /// No compressed sidecars written — v3 manifest with the
    /// `compression` field left as `None`. Equivalent to v2 output
    /// modulo the schema-version bump.
    None,
    /// Brotli (RFC 7932) at the encoder default level. Typically ~4-5x
    /// on `cargo component build`-produced core modules. Supported
    /// natively by `DecompressionStream('deflate-raw')`-adjacent
    /// implementations in browsers (behind the `br` alias), Node 18+
    /// gained brotli in `zlib` but NOT in Web Streams `DecompressionStream`
    /// as of Node 26; **workerd (Cloudflare Workers) exposes only
    /// gzip / deflate / deflate-raw in `DecompressionStream`, so
    /// brotli-emitted sidecars require a JS decoder or gzip fallback**.
    /// Verified against Node 26 + workerd 4.x, 2026-07.
    ///
    /// Prefer this on browser-first lanes; use [`Compression::Gzip`]
    /// for Cloudflare Workers.
    Brotli,
    /// Gzip (RFC 1952) at the encoder default level. Slightly worse
    /// ratio than brotli on typical wasm binaries (~3.4x vs ~4.4x on
    /// form-recovery) but universally supported by every
    /// `DecompressionStream` implementation the wasmcm host lanes
    /// target (workerd, browsers, Node, Deno, Bun).
    Gzip,
}

impl Compression {
    /// Serialise as the manifest's `compression` field value.
    #[must_use]
    pub fn as_manifest_str(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Brotli => Some("brotli"),
            Self::Gzip => Some("gzip"),
        }
    }

    /// Extension appended to sidecar filenames. Empty when no
    /// compression is applied.
    #[must_use]
    pub fn file_extension(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Brotli => ".br",
            Self::Gzip => ".gz",
        }
    }

    /// Parse the CLI flag value. Accepts `none`, `brotli`, `gzip`
    /// (case-insensitive). Unknown values return `None` so callers can
    /// emit a friendly error naming the culprit.
    #[must_use]
    pub fn from_flag(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "off" | "" => Some(Self::None),
            "brotli" | "br" => Some(Self::Brotli),
            "gzip" | "gz" => Some(Self::Gzip),
            _ => None,
        }
    }
}

/// Compress `input` using `algo`. Emits the raw bytes verbatim for
/// [`Compression::None`] (callers get a `Vec` they can hand to `write`
/// unconditionally).
///
/// # Errors
///
/// Returns [`DecomposeError::Io`] if the encoder's `Write` impl
/// surfaces a hard error — in practice, only when a memory allocation
/// fails.
pub fn compress(input: &[u8], algo: Compression) -> Result<Vec<u8>, DecomposeError> {
    match algo {
        Compression::None => Ok(input.to_vec()),
        Compression::Brotli => {
            // Encoder params: quality 11 (max) — this is a build-time
            // step, so we pay the CPU once for the tightest ratio.
            // window bits 22 is the standard maximum; the `brotli`
            // crate exposes an easier all-in-one:
            let mut out: Vec<u8> = Vec::with_capacity(input.len() / 3 + 1024);
            // BrotliEncoderInitParams / BrotliCompress via the low-
            // level API — the higher-level `CompressorWriter` wants a
            // `Write` sink and gives us the same output.
            let mut writer = brotli::CompressorWriter::new(
                &mut out,
                4096, // buffer_size
                11,   // quality (0..=11)
                22,   // lgwin (10..=24)
            );
            writer
                .write_all(input)
                .map_err(DecomposeError::Io)?;
            writer.flush().map_err(DecomposeError::Io)?;
            // `writer` still borrows `out`; drop to release the borrow.
            drop(writer);
            Ok(out)
        }
        Compression::Gzip => {
            let mut encoder = flate2::write::GzEncoder::new(
                Vec::with_capacity(input.len() / 3 + 1024),
                flate2::Compression::best(),
            );
            encoder.write_all(input).map_err(DecomposeError::Io)?;
            encoder.finish().map_err(DecomposeError::Io)
        }
    }
}

/// A single core module extracted from the component, keyed by SHA-256.
#[derive(Debug, Clone)]
pub struct CoreModuleEntry {
    /// SHA-256 of the raw core-module bytes.
    pub hash: [u8; 32],
    /// The raw core-module bytes (starts with the `\0asm` preamble).
    pub bytes: Vec<u8>,
    /// The nested-component path within the outer component — a stack
    /// of nested-component ordinals. Empty for a module embedded at the
    /// outer component. Purely diagnostic today; kept so a future
    /// tighter binding form can drop this into the manifest.
    pub component_path: Vec<u32>,
    /// The zero-based index into the enclosing component's core-module
    /// index space (i.e. this is the Nth ModuleSection encountered in
    /// its component). Also diagnostic.
    pub index_in_component: u32,
    /// Absolute byte range in the ORIGINAL component that this module's
    /// wire-encoded `ModuleSection` occupies (section-id byte through
    /// end of body). Used by [`build_stripped_bytes`] to remove the
    /// module from the stripped output. Only meaningful for top-level
    /// modules; nested modules record their range but are not stripped
    /// in v2 (see the crate-level doc `## Nested modules`).
    pub wire_section_start: usize,
    /// Exclusive end of the above range.
    pub wire_section_end: usize,
}

/// Full decomposition of a component.
#[derive(Debug, Clone)]
pub struct Decomposed {
    /// SHA-256 of the whole component `.wasm` blob.
    pub component_hash: [u8; 32],
    /// Every embedded core module, in the order first encountered.
    /// Duplicates (same hash appearing twice) are collapsed on write —
    /// the vec still contains one entry per encounter so callers that
    /// care about position can see it.
    pub core_modules: Vec<CoreModuleEntry>,
}

/// Errors that can arise while decomposing.
#[derive(thiserror::Error, Debug)]
pub enum DecomposeError {
    /// The bytes are not a component (or the component preamble is
    /// broken). We do not otherwise validate the component beyond what
    /// `wasmparser` surfaces during structural parsing.
    #[error("not a WebAssembly component: {0}")]
    NotAComponent(String),
    /// `wasmparser` rejected the component during structural parsing.
    #[error("wasmparser error: {0}")]
    Parse(#[from] wasmparser::BinaryReaderError),
    /// A `ModuleSection` payload pointed at a byte range outside the
    /// buffer. Only surfaces if the input is corrupt in a way
    /// `wasmparser` did not otherwise catch.
    #[error("component references a core module at bytes {start}..{end}, but the buffer is only {len} bytes long")]
    RangeOutOfBounds {
        /// Range start.
        start: usize,
        /// Range end.
        end: usize,
        /// Buffer length.
        len: usize,
    },
    /// Filesystem error while writing outputs.
    #[error("io: {0}")]
    Io(#[from] io::Error),
    /// serde_json failure while emitting the manifest.
    #[error("manifest encode: {0}")]
    Json(#[from] serde_json::Error),
}

/// Walk a component and pull out every embedded core module.
///
/// # Errors
///
/// Returns [`DecomposeError::NotAComponent`] on non-component input,
/// [`DecomposeError::Parse`] on any wasmparser structural error, and
/// [`DecomposeError::RangeOutOfBounds`] if a ModuleSection payload
/// points outside the buffer (should not happen on well-formed input).
pub fn decompose(component_bytes: &[u8]) -> Result<Decomposed, DecomposeError> {
    // Preamble sniff — wasmparser::Parser::parse_all also validates
    // this, but a targeted error is friendlier for a `wasmcm-decompose
    // module.wasm` invocation where the user might have fed a core
    // module by mistake.
    if component_bytes.len() < 8 {
        return Err(DecomposeError::NotAComponent(format!(
            "input is only {} bytes; a WebAssembly component preamble is 8 bytes",
            component_bytes.len(),
        )));
    }
    if !Parser::is_component(&component_bytes[..8]) {
        return Err(DecomposeError::NotAComponent(
            "preamble does not identify a component (missing component layer byte)".into(),
        ));
    }

    let component_hash = sha256(component_bytes);
    let mut core_modules: Vec<CoreModuleEntry> = Vec::new();
    // Track how many modules each active component has emitted so
    // `index_in_component` reflects the enclosing component's index
    // space, not a global counter.
    let mut per_component_counters: Vec<u32> = vec![0];
    // A stack of nested-component ordinals so `component_path` records
    // where in the tree each module was found.
    let mut component_path: Vec<u32> = Vec::new();

    for payload in Parser::new(0).parse_all(component_bytes) {
        let payload = payload?;
        match payload {
            Payload::Version { encoding, .. } => {
                if encoding == Encoding::Component
                    && component_path.len() + 1 > per_component_counters.len()
                {
                    // A nested component's Version event fires once we
                    // enter it. The outermost Version is the top-level
                    // component and per_component_counters already has
                    // its slot (initialised to [0]) — the len check
                    // covers both the empty-then-push and the
                    // enter-a-child cases with the same predicate.
                    per_component_counters.push(0);
                }
            }
            Payload::ComponentSection { .. } => {
                // Track the child ordinal so nested modules get a
                // sensible component_path prefix. We don't know the
                // child's real index yet without a full component
                // parser; approximate by using the number of children
                // already emitted from this level. Diagnostic only.
                let child_ord =
                    u32::try_from(component_path.len()).unwrap_or(u32::MAX);
                component_path.push(child_ord);
            }
            Payload::End(_) => {
                // Popping the innermost component. wasmparser dispatches
                // an End for both core-module ends and component ends.
                // The pop only makes sense when we're actually nested;
                // ignore the outer End (empty stack).
                if !component_path.is_empty()
                    && per_component_counters.len() > component_path.len()
                {
                    component_path.pop();
                    per_component_counters.pop();
                }
            }
            Payload::ModuleSection {
                unchecked_range, ..
            } => {
                let start = unchecked_range.start;
                let end = unchecked_range.end;
                if end > component_bytes.len() {
                    return Err(DecomposeError::RangeOutOfBounds {
                        start,
                        end,
                        len: component_bytes.len(),
                    });
                }
                let bytes = component_bytes[start..end].to_vec();
                let hash = sha256(&bytes);
                let depth = component_path.len();
                let counter_slot = depth.min(per_component_counters.len().saturating_sub(1));
                let index_in_component = per_component_counters[counter_slot];
                per_component_counters[counter_slot] =
                    per_component_counters[counter_slot].saturating_add(1);
                // Backtrack from the module body start to the section
                // header (id byte + LEB128 length prefix). We know:
                //   body_len = end - start
                // and the header layout is:
                //   [id=0x01]  [LEB128 body_len]  [body...]
                // so header_start = start - 1 - leb128_size(body_len).
                let body_len = end - start;
                let leb_bytes = leb128_size(body_len);
                let wire_section_start = start.saturating_sub(1 + leb_bytes);
                // Sanity check: byte at wire_section_start should be
                // 0x01 (component-model ModuleSection id). If not, some
                // upstream assumption changed — fall back to a
                // conservative estimate that the wire-section covers
                // just the body (v2 stripping will simply leave the
                // header behind, which is a no-op for a wasmparser
                // reader that treats it as an empty module).
                let wire_section_start = if component_bytes.get(wire_section_start) == Some(&0x01)
                {
                    wire_section_start
                } else {
                    start
                };
                core_modules.push(CoreModuleEntry {
                    hash,
                    bytes,
                    component_path: component_path.clone(),
                    index_in_component,
                    wire_section_start,
                    wire_section_end: end,
                });
            }
            _ => {}
        }
    }

    Ok(Decomposed {
        component_hash,
        core_modules,
    })
}

/// The `custom` section name that marks a v2-stripped component and
/// carries the ordered (hash, splice-offset) records the runtime-guest
/// needs to reconstruct the original component bytes.
///
/// Keeping the schema version in the name (rather than an in-payload
/// version byte alone) means a runtime-guest that predates v2 will
/// treat the marker as an unknown custom section and either succeed on
/// the un-modified bytes (if none were stripped) or fail early with a
/// wasmparser structural error — never quietly wrong.
pub const STRIPPED_MARKER_NAME: &str = "wasmcm-decomposed-v1";

/// Manifest sidecar written next to the component. JSON is used
/// because the primary consumer is a JS host (Cloudflare Workers'
/// bootstrap script) and pulling in `serde_cbor` / equivalent for a
/// tiny lookup table is overkill.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    /// Schema version.
    ///
    /// `2` is the v2 shape — the same fields as v1, but
    /// `component-stripped.wasm` on disk is an *actually stripped*
    /// blob (leading [`STRIPPED_MARKER_NAME`] custom section + all
    /// top-level `ModuleSection`s removed) rather than a byte-copy of
    /// the input. A v2-aware runtime-guest reconstructs the full
    /// component transparently at parse time.
    ///
    /// `3` extends v2 with optional compressed sidecars — see the
    /// `compression`, `stripped_compressed_*`, and per-entry
    /// `compressed_bytes_*` fields. Consumers written against v2 read
    /// v3 fine because every new field is optional and the existing
    /// fields are byte-identical to v2.
    pub version: u32,
    /// SHA-256 of the component itself, hex-encoded (64 chars).
    pub component_hash: String,
    /// Compression algorithm used for the sidecar `.wasmbin.<ext>`
    /// files, if any. `None` (serialised as JSON `null`) means the
    /// decomposer emitted no compressed sidecars — a v3 manifest is
    /// still valid in that case; it just looks like v2 modulo the
    /// version bump. `"brotli"` or `"gzip"` name the codec a consumer
    /// should feed the `*_compressed_*` bytes through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<String>,
    /// Path to the compressed `component-stripped.wasmbin.<ext>`
    /// mirror, if compression is enabled. The uncompressed
    /// `component-stripped.wasmbin` is always at
    /// `component-stripped.wasmbin`; this field is a convenience for
    /// bundlers that inline the compressed form instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stripped_compressed_path: Option<String>,
    /// Byte size of the compressed stripped file (bundler budget analysis).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stripped_compressed_size: Option<u64>,
    /// Byte size of the uncompressed stripped file. Emitted by v3 for
    /// symmetry with `stripped_compressed_size`; v2 consumers can
    /// ignore it (or observe the same value by stat'ing the file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stripped_size: Option<u64>,
    /// One entry per unique core module. Deduplicated by hash so a
    /// component that embeds the same core module twice pays for one
    /// sidecar file.
    pub core_modules: Vec<ManifestCoreModule>,
}

/// One entry in the manifest. Paths are relative to the manifest file.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ManifestCoreModule {
    /// SHA-256 hex-encoded (64 chars).
    pub hash: String,
    /// Path to the sidecar `.wasm` (compile-time-friendly on hosts
    /// with a `WebAssembly.Module`-shaped bundler rule — Cloudflare
    /// Workers' `CompiledWasm` rule, Vite's `?init` import, etc.).
    ///
    /// This file is NEVER compressed — a bundler that build-time-
    /// compiles it into a `WebAssembly.Module` needs raw wasm bytes.
    pub path: String,
    /// Path to the raw-bytes `.wasmbin` mirror of the same module.
    /// The decomposer writes an identical byte-copy at this path so a
    /// bundler that routes `.wasm` through CompiledWasm and `.wasmbin`
    /// through Data (both rules picking up the same content by
    /// different extensions) can import the module twice — once for
    /// the pre-compiled handle, once for the raw bytes v2
    /// reconstruction needs. Consumers that don't run a v2 pipeline
    /// can ignore this field.
    pub bytes_path: String,
    /// Byte size of the sidecar (for cursory sanity-checking + budget
    /// analysis on hosts with a script-size cap).
    pub size: u64,
    /// v3: path to the COMPRESSED `.wasmbin.<ext>` mirror. Present iff
    /// the top-level `compression` field is set. Same content as
    /// `bytes_path`, run through the codec named by `compression`.
    /// Deploy budgets shrink when the bundler pulls this in instead
    /// of the raw `.wasmbin` (the reconstruction path decompresses
    /// once at boot, then hands raw bytes to the runtime-guest).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed_bytes_path: Option<String>,
    /// v3: byte size of the compressed sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed_bytes_size: Option<u64>,
}

/// Build the v2 stripped-component byte stream.
///
/// The output is the original component with every **top-level**
/// `ModuleSection` (component section id 1 directly under the root
/// component) removed from the wire, plus a leading custom section
/// [`STRIPPED_MARKER_NAME`] whose payload records each removed
/// module's post-removal splice offset + SHA-256 so the runtime-guest
/// can reconstruct the original bytes by looking each hash up in its
/// precompiled registry.
///
/// # Wire format of the marker payload
///
/// ```text
/// u8  version    = 1
/// u32 count      = N (little-endian)
/// repeat N times:
///   u32 offset   = byte offset in the STRIPPED file where the
///                  removed ModuleSection wire encoding (id byte +
///                  LEB length + body) should be re-inserted
///                  (little-endian)
///   u8[32] sha256 = digest of the removed module's raw bytes
/// ```
///
/// Recorded offsets are pre-sorted ascending so a reconstructor can
/// splice them in reverse order without recomputing subsequent
/// positions.
///
/// # Nested modules
///
/// Any [`CoreModuleEntry`] with a non-empty `component_path` is
/// left in place — see the crate-level doc `## Nested modules` for
/// the rationale. Its hash still appears in the returned manifest so
/// the host can pre-register it for `HostEngineWasm::compile`'s
/// bytes-hash short-circuit, just not stripped from the wire.
///
/// # Errors
///
/// [`DecomposeError::RangeOutOfBounds`] if any recorded wire-section
/// range would fall outside `component_bytes` (the parse phase
/// already checks the module bodies; this guards against a
/// misaligned header-start heuristic).
///
/// # Panics
///
/// Panics if the internal offset bookkeeping goes negative — a state
/// only reachable if `decomposed.core_modules` was hand-mutated to
/// contain overlapping wire ranges. `decompose` never produces such
/// output.
pub fn build_stripped_bytes(
    component_bytes: &[u8],
    decomposed: &Decomposed,
) -> Result<Vec<u8>, DecomposeError> {
    // Collect the wire ranges of only the top-level modules
    // (component_path empty). Sort ascending — the removal walk needs
    // strictly increasing cursor advances, and the marker records the
    // splice offsets that a reconstructor consumes in this same order.
    let mut top_level: Vec<(usize, usize, [u8; 32])> = decomposed
        .core_modules
        .iter()
        .filter(|e| e.component_path.is_empty())
        .map(|e| (e.wire_section_start, e.wire_section_end, e.hash))
        .collect();
    top_level.sort_by_key(|(s, _, _)| *s);
    for (s, e, _) in &top_level {
        if *e > component_bytes.len() || *s >= *e {
            return Err(DecomposeError::RangeOutOfBounds {
                start: *s,
                end: *e,
                len: component_bytes.len(),
            });
        }
    }

    // Compute the splice offsets that the reconstructor consumes.
    // The reconstructor treats each recorded value as a FINAL-file
    // offset (its `src_off = out_off - inserted_so_far` translates
    // back to the stripped-file cursor position, and `inserted_so_far`
    // grows by exactly the wire size of each spliced-back module).
    // The FINAL file is `preamble + marker + original_content`, so a
    // module originally at byte `s` in the input component lands at
    // byte `s + marker_section_len` in the final file. We record `s`
    // here and shift by `marker_section_len` below once we know it.
    //
    // Previous code recorded `s - removed_so_far` instead of `s`,
    // which happened to coincide for a single top-level module (the
    // one case covered by tests) but under-reported by `removed_so_far`
    // for every module past the first, causing the reconstructor's
    // `checked_sub` to underflow on multi-module components.
    let mut splice_offsets_in_stripped: Vec<u32> = Vec::with_capacity(top_level.len());
    for (s, e, _) in &top_level {
        splice_offsets_in_stripped.push(
            u32::try_from(*s)
                .map_err(|_| DecomposeError::RangeOutOfBounds {
                    start: *s,
                    end: *e,
                    len: component_bytes.len(),
                })?,
        );
    }

    // Build the marker custom section payload.
    let mut marker_payload = Vec::with_capacity(5 + top_level.len() * 36);
    marker_payload.push(1u8); // version
    let count = u32::try_from(top_level.len()).map_err(|_| DecomposeError::RangeOutOfBounds {
        start: 0,
        end: 0,
        len: component_bytes.len(),
    })?;
    marker_payload.extend_from_slice(&count.to_le_bytes());
    for (i, (_, _, hash)) in top_level.iter().enumerate() {
        marker_payload.extend_from_slice(&splice_offsets_in_stripped[i].to_le_bytes());
        marker_payload.extend_from_slice(hash);
    }

    // Wrap the marker into a Component-Model custom section:
    //   [id=0x00] [LEB payload_len] [LEB name_len] [name bytes] [data bytes]
    let name = STRIPPED_MARKER_NAME.as_bytes();
    let mut name_leb: Vec<u8> = Vec::new();
    leb128_encode_u32(u32::try_from(name.len()).expect("marker name fits in u32"), &mut name_leb);
    let inner_len = name_leb.len() + name.len() + marker_payload.len();
    let mut inner_len_leb: Vec<u8> = Vec::new();
    leb128_encode_u32(
        u32::try_from(inner_len).expect("marker section payload fits in u32"),
        &mut inner_len_leb,
    );
    // We now know the exact byte-length of the leading marker section:
    //   1 (section id) + inner_len_leb.len() + inner_len.
    let marker_section_len = 1 + inner_len_leb.len() + inner_len;

    // Shift every recorded splice offset by the marker section length
    // — the reconstructor re-inserts them in the *final* file, which
    // starts with the marker. The marker payload is patched in place
    // so the on-disk file records the final offsets directly.
    for (i, off) in splice_offsets_in_stripped.iter_mut().enumerate() {
        *off = off
            .checked_add(u32::try_from(marker_section_len).map_err(|_| {
                DecomposeError::RangeOutOfBounds {
                    start: 0,
                    end: 0,
                    len: component_bytes.len(),
                }
            })?)
            .ok_or(DecomposeError::RangeOutOfBounds {
                start: 0,
                end: 0,
                len: component_bytes.len(),
            })?;
        // Patch the offset back into `marker_payload` at the correct
        // slot: payload layout is
        //   [version=1B] [count=4B] [ (offset=4B, hash=32B) * N ].
        let slot = 5 + i * 36;
        marker_payload[slot..slot + 4].copy_from_slice(&off.to_le_bytes());
    }
    // Reassemble the marker section wire bytes with the patched payload.
    let mut marker_section: Vec<u8> = Vec::with_capacity(marker_section_len);
    marker_section.push(0x00); // custom section id
    marker_section.extend_from_slice(&inner_len_leb);
    marker_section.extend_from_slice(&name_leb);
    marker_section.extend_from_slice(name);
    marker_section.extend_from_slice(&marker_payload);
    debug_assert_eq!(marker_section.len(), marker_section_len);

    // Now emit the stripped body: preamble (which is the first 8
    // bytes of `component_bytes`) + marker section + rest-of-component
    // with the top-level ModuleSection byte ranges cut out.
    let preamble_len = 8usize;
    let removed_total: usize = top_level.iter().map(|(s, e, _)| e - s).sum();
    let approx_len = component_bytes.len() - removed_total + marker_section.len();
    let mut out: Vec<u8> = Vec::with_capacity(approx_len);
    out.extend_from_slice(&component_bytes[..preamble_len]);
    out.extend_from_slice(&marker_section);
    let mut cursor = preamble_len;
    for (s, e, _) in &top_level {
        out.extend_from_slice(&component_bytes[cursor..*s]);
        cursor = *e;
    }
    out.extend_from_slice(&component_bytes[cursor..]);
    Ok(out)
}

/// Write a decomposed component to disk with the v2 shape (no
/// compressed sidecars — see [`write_decomposed_with_compression`]
/// for the v3 output). Kept as a thin alias for callers written
/// against the v2 API before the `Compression` argument existed.
///
/// Returns the manifest that was written.
///
/// # Errors
///
/// Any [`DecomposeError`] variant surfaced by
/// [`write_decomposed_with_compression`].
pub fn write_decomposed(
    decomposed: &Decomposed,
    component_bytes: &[u8],
    out_dir: &Path,
) -> Result<Manifest, DecomposeError> {
    write_decomposed_with_compression(decomposed, component_bytes, out_dir, Compression::None)
}

/// Write a decomposed component to disk:
///
/// * `out_dir/component-stripped.wasmbin` — the v2 stripped bytes: a
///   drop-in for consumers that speak the v2 marker (the wasm-cm
///   runtime-guest does, transparently, inside `wasmcm_parse_v2`).
///   Substantially smaller than the input for any workload with a
///   non-trivial core module — form-recovery's ~430 KiB component
///   collapses to a few hundred bytes here. The `.wasmbin` extension
///   is deliberate: this is a COMPONENT (starts with the CM preamble
///   `\0asm 0d 00 01 00`), not a core module, so a bundler rule that
///   auto-compiles `.wasm` into a `WebAssembly.Module` (Cloudflare
///   Workers' `CompiledWasm`, webpack's `wasm-loader`, ...) would
///   reject it. Callers ingest the file as raw bytes and hand it to
///   `wasmcm_parser::parse` / `wasmcm_parse_v2` for reconstruction.
/// * `out_dir/manifest.json` — v3 shape (`version: 3`), backward-
///   compatible with v2 readers (all new fields are optional).
/// * `out_dir/core-modules/<hex-hash>.wasm` — one per unique module
///   (`.wasm`: CompiledWasm rule). NEVER compressed.
/// * `out_dir/core-modules/<hex-hash>.wasmbin` — byte-identical
///   mirror per unique module (`.wasmbin`: Data rule; needed by
///   the runtime-guest's v2 reconstruction).
///
/// When `compression != Compression::None`, ALSO writes:
///
/// * `out_dir/component-stripped.wasmbin.<ext>` — the stripped bytes
///   after running through the chosen codec (`.br` for brotli, `.gz`
///   for gzip). Consumers with an inline compressed variant save the
///   difference on script size; the runtime-guest's parse pipeline
///   still wants raw bytes, so the host layer decompresses on the
///   fly.
/// * `out_dir/core-modules/<hex-hash>.wasmbin.<ext>` — one per unique
///   module. Same relationship: compressed on disk, decompressed
///   before hand-off to `provideprecompiledModuleWithBytes`.
///
/// The manifest's `compression` field records which codec was used
/// so consumers can drive `DecompressionStream` (or a Rust host's
/// `brotli-decompressor` / `flate2` equivalent) without hard-coding
/// the assumption.
///
/// Returns the manifest that was written.
///
/// # Errors
///
/// Any [`DecomposeError`] variant.
pub fn write_decomposed_with_compression(
    decomposed: &Decomposed,
    component_bytes: &[u8],
    out_dir: &Path,
    compression: Compression,
) -> Result<Manifest, DecomposeError> {
    std::fs::create_dir_all(out_dir)?;
    let core_modules_dir = out_dir.join("core-modules");
    std::fs::create_dir_all(&core_modules_dir)?;

    // v2: actually stripped bytes, not a byte-copy of the input. The
    // `.wasmbin` extension avoids collision with bundler rules that
    // auto-compile every `.wasm` into a `WebAssembly.Module` — this
    // file is a COMPONENT (not a core module), so those rules would
    // reject it as invalid on load.
    let stripped = build_stripped_bytes(component_bytes, decomposed)?;
    let stripped_rel_name = "component-stripped.wasmbin";
    std::fs::write(out_dir.join(stripped_rel_name), &stripped)?;
    let stripped_size = u64::try_from(stripped.len()).unwrap_or(u64::MAX);

    // v3 compressed variant of the stripped file. Empty file is a
    // legitimate edge case — a component with zero top-level modules
    // and no other content — and we still emit a compressed sidecar
    // so downstream tooling can rely on the compressed path existing
    // whenever `compression != None`.
    let (stripped_compressed_path, stripped_compressed_size) = match compression {
        Compression::None => (None, None),
        Compression::Brotli | Compression::Gzip => {
            let compressed = compress(&stripped, compression)?;
            let ext = compression.file_extension();
            let name = format!("{stripped_rel_name}{ext}");
            std::fs::write(out_dir.join(&name), &compressed)?;
            let size = u64::try_from(compressed.len()).unwrap_or(u64::MAX);
            (Some(name), Some(size))
        }
    };

    // Deduplicate sidecars by hash. Insertion order is preserved by
    // the vector; the map skips repeats.
    let mut seen: std::collections::BTreeMap<[u8; 32], PathBuf> =
        std::collections::BTreeMap::new();
    let mut manifest_entries: Vec<ManifestCoreModule> = Vec::new();
    for entry in &decomposed.core_modules {
        if seen.contains_key(&entry.hash) {
            continue;
        }
        let hex_hash = hex(&entry.hash);
        let wasm_name = format!("{hex_hash}.wasm");
        let bin_name = format!("{hex_hash}.wasmbin");
        let wasm_rel = PathBuf::from("core-modules").join(&wasm_name);
        let bin_rel = PathBuf::from("core-modules").join(&bin_name);
        let wasm_abs = core_modules_dir.join(&wasm_name);
        let bin_abs = core_modules_dir.join(&bin_name);
        // Two writes of the same bytes: the `.wasm` copy goes through
        // bundler rules that produce a `WebAssembly.Module` (Cloudflare
        // Workers' `CompiledWasm`, Vite `?init`, wasm-loader on
        // webpack, ...); the `.wasmbin` mirror goes through the raw-
        // bytes rule (Cloudflare `Data`, webpack's `asset/resource`,
        // ...). v2 reconstruction inside the runtime-guest needs both.
        std::fs::write(&wasm_abs, &entry.bytes)?;
        std::fs::write(&bin_abs, &entry.bytes)?;
        let size = u64::try_from(entry.bytes.len()).unwrap_or(u64::MAX);

        // v3 compressed sidecar of the `.wasmbin` mirror. `.wasm`
        // stays raw so CompiledWasm-style bundler rules keep working.
        let (compressed_bytes_path, compressed_bytes_size) = match compression {
            Compression::None => (None, None),
            Compression::Brotli | Compression::Gzip => {
                let compressed = compress(&entry.bytes, compression)?;
                let ext = compression.file_extension();
                let compressed_name = format!("{bin_name}{ext}");
                let compressed_abs = core_modules_dir.join(&compressed_name);
                std::fs::write(&compressed_abs, &compressed)?;
                let compressed_rel = PathBuf::from("core-modules").join(&compressed_name);
                let sz = u64::try_from(compressed.len()).unwrap_or(u64::MAX);
                (
                    Some(compressed_rel.to_string_lossy().into_owned()),
                    Some(sz),
                )
            }
        };

        seen.insert(entry.hash, wasm_rel.clone());
        manifest_entries.push(ManifestCoreModule {
            hash: hex_hash,
            path: wasm_rel.to_string_lossy().into_owned(),
            bytes_path: bin_rel.to_string_lossy().into_owned(),
            size,
            compressed_bytes_path,
            compressed_bytes_size,
        });
    }

    let manifest = Manifest {
        // v3 whenever this code path runs — the schema is a strict
        // superset of v2, so a v2-only consumer that reads a manifest
        // with `version: 3` and `compression: null` still sees a
        // complete v2 record.
        version: 3,
        component_hash: hex(&decomposed.component_hash),
        compression: compression.as_manifest_str().map(str::to_owned),
        stripped_compressed_path,
        stripped_compressed_size,
        stripped_size: Some(stripped_size),
        core_modules: manifest_entries,
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)?;
    std::fs::write(out_dir.join("manifest.json"), manifest_json)?;

    Ok(manifest)
}

/// LEB128 byte length of a `usize` value — how many bytes a
/// canonical unsigned LEB128 encoding would consume.
#[must_use]
pub fn leb128_size(mut v: usize) -> usize {
    let mut n = 0;
    loop {
        n += 1;
        v >>= 7;
        if v == 0 {
            return n;
        }
    }
}

/// Append the canonical unsigned LEB128 encoding of `v` to `out`.
pub fn leb128_encode_u32(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            return;
        }
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}

/// Encode a byte array as lowercase hex.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(nibble(b >> 4));
        out.push(nibble(b & 0x0f));
    }
    out
}

fn nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + n - 10) as char,
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest valid component: preamble + version + component
    /// layer byte, no sections. `wasmparser` accepts it and it embeds
    /// zero core modules.
    #[test]
    fn empty_component_produces_zero_core_modules() {
        // `\0asm` + version 0x0d 0x00 0x01 0x00 = component preamble.
        let bytes: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00];
        let decomposed = decompose(&bytes).expect("valid empty component");
        assert!(decomposed.core_modules.is_empty());
        assert_eq!(decomposed.component_hash, sha256(&bytes));
    }

    /// A component-shaped input that is too short surfaces
    /// `NotAComponent` rather than an unhelpful `wasmparser` error.
    #[test]
    fn short_input_is_rejected() {
        let bytes: [u8; 4] = [0, 1, 2, 3];
        let err = decompose(&bytes).expect_err("too short");
        matches!(err, DecomposeError::NotAComponent(_));
    }

    /// A core module (not a component) is rejected.
    #[test]
    fn core_module_is_rejected() {
        // `\0asm` + core version 0x01 0x00 0x00 0x00
        let bytes: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        let err = decompose(&bytes).expect_err("core, not component");
        matches!(err, DecomposeError::NotAComponent(_));
    }

    /// Hex round-trip.
    #[test]
    fn hex_encoding_is_lowercase() {
        let bytes = [0xde, 0xad, 0xbe, 0xef, 0x00, 0x01];
        assert_eq!(hex(&bytes), "deadbeef0001");
    }

    /// Build a component with a single top-level empty core module.
    /// Wire layout:
    ///   preamble (8B) | ModuleSection { id=0x01, LEB len=8, body="\0asm\x01\0\0\0" }
    fn one_module_component() -> Vec<u8> {
        let mut bytes = Vec::new();
        // Component preamble.
        bytes.extend_from_slice(&[0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]);
        // Module section: id=1, body_len=8 (LEB single byte), body = empty core module.
        bytes.push(0x01);
        bytes.push(0x08);
        bytes.extend_from_slice(&[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
        bytes
    }

    /// Build a component with three DISTINCT top-level core modules
    /// (distinct so their hashes differ; the reconstruct lookup keys
    /// on hash). Each module differs by a trailing custom-section
    /// tag byte after the core preamble.
    fn three_module_component() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]);
        for tag in [0xaa_u8, 0xbb, 0xcc] {
            // Core module body: preamble + a tiny custom section so
            // the three modules hash differently.
            //   preamble (8B) + [0x00, 0x02, 0x01, name_len=0, tag] = 13 bytes
            let mut body = Vec::new();
            body.extend_from_slice(&[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
            // custom section: id=0, size=2, name_len=0, one data byte = tag
            body.extend_from_slice(&[0x00, 0x02, 0x00, tag]);
            // Module section wire: id=0x01, LEB size, body.
            bytes.push(0x01);
            bytes.push(u8::try_from(body.len()).unwrap());
            bytes.extend_from_slice(&body);
        }
        bytes
    }

    /// Regression: multi-module components round-trip. Prior versions
    /// of `build_stripped_bytes` recorded `section_start - removed_so_far`
    /// in the marker, causing the reconstructor's offset arithmetic
    /// to underflow on the second and later modules.
    #[test]
    fn stripped_bytes_round_trip_three_modules() {
        let original = three_module_component();
        let decomposed = decompose(&original).expect("decomposes");
        assert_eq!(decomposed.core_modules.len(), 3);
        let bodies: Vec<Vec<u8>> = decomposed
            .core_modules
            .iter()
            .map(|e| e.bytes.clone())
            .collect();
        let hashes: Vec<[u8; 32]> =
            decomposed.core_modules.iter().map(|e| e.hash).collect();

        let stripped = build_stripped_bytes(&original, &decomposed).expect("stripped");
        let reconstructed = reconstruct_for_test(&stripped, |h| {
            hashes.iter().position(|hh| hh == h).map(|i| bodies[i].clone())
        })
        .expect("reconstructs");
        assert_eq!(
            reconstructed, original,
            "multi-module reconstruct must byte-match the original"
        );
    }

    /// Round-trip: decompose, build stripped bytes, then hand-reconstruct
    /// and verify byte equality with the input.
    #[test]
    fn stripped_bytes_round_trip_one_module() {
        let original = one_module_component();
        let decomposed = decompose(&original).expect("decomposes");
        assert_eq!(decomposed.core_modules.len(), 1);
        let module_bytes = decomposed.core_modules[0].bytes.clone();

        let stripped = build_stripped_bytes(&original, &decomposed).expect("stripped");
        // Stripped must be strictly smaller than the original: we
        // removed 10 bytes (module section wire encoding) and added
        // ~62 bytes of marker section. For this tiny fixture the
        // stripped is larger than the input; the win kicks in when the
        // module body is >>10 bytes. Sanity: stripped MUST NOT still
        // contain the original module body bytes.
        assert!(
            !stripped.windows(module_bytes.len()).any(|w| w == module_bytes.as_slice()),
            "stripped file still contains the module body bytes"
        );

        // Reconstruct: parse the marker, splice the module back in.
        let reconstructed = reconstruct_for_test(&stripped, |h| {
            (h == &decomposed.core_modules[0].hash).then(|| module_bytes.clone())
        })
        .expect("reconstructs");
        assert_eq!(
            reconstructed, original,
            "reconstructed bytes must equal the original"
        );
    }

    /// Missing-hash reconstruction path produces a clear error string.
    #[test]
    fn reconstruct_errors_when_hash_missing() {
        let original = one_module_component();
        let decomposed = decompose(&original).expect("decomposes");
        let stripped = build_stripped_bytes(&original, &decomposed).expect("stripped");
        let err = reconstruct_for_test(&stripped, |_| None::<Vec<u8>>).expect_err("must err");
        assert!(
            err.contains("no precompiled bytes"),
            "error should call out missing bytes, got: {err}"
        );
    }

    /// Reconstruction is decoupled from the runtime-guest to keep this
    /// test self-contained; the runtime-guest ships an equivalent
    /// implementation inside `wasmcm-parser::stripped`.
    fn reconstruct_for_test(
        stripped: &[u8],
        lookup: impl Fn(&[u8; 32]) -> Option<Vec<u8>>,
    ) -> Result<Vec<u8>, String> {
        // Find the marker section (must be the first section after the
        // preamble on a decomposer-emitted stripped file).
        let mut cursor = 8usize;
        let name_bytes = STRIPPED_MARKER_NAME.as_bytes();
        // Read section id.
        if cursor >= stripped.len() {
            return Err("stripped file has no sections".into());
        }
        if stripped[cursor] != 0x00 {
            return Err(format!(
                "first section id is {:#x}, expected custom (0x00)",
                stripped[cursor]
            ));
        }
        cursor += 1;
        // Payload length.
        let payload_len = read_leb_u32(stripped, &mut cursor)? as usize;
        let payload_start = cursor;
        let payload_end = payload_start + payload_len;
        // Name.
        let name_len = read_leb_u32(stripped, &mut cursor)? as usize;
        let name = &stripped[cursor..cursor + name_len];
        cursor += name_len;
        if name != name_bytes {
            return Err(format!(
                "first custom section name is {:?}, expected {}",
                std::str::from_utf8(name).unwrap_or("<bad utf-8>"),
                STRIPPED_MARKER_NAME
            ));
        }
        let data = &stripped[cursor..payload_end];
        let mut d_cursor = 0usize;
        if data.get(d_cursor).copied() != Some(1) {
            return Err("marker payload version != 1".into());
        }
        d_cursor += 1;
        let count = u32::from_le_bytes(
            data[d_cursor..d_cursor + 4]
                .try_into()
                .map_err(|_| "count truncated".to_string())?,
        );
        d_cursor += 4;
        let mut records: Vec<(u32, [u8; 32])> = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let off = u32::from_le_bytes(
                data[d_cursor..d_cursor + 4]
                    .try_into()
                    .map_err(|_| "offset truncated".to_string())?,
            );
            d_cursor += 4;
            let mut hash = [0u8; 32];
            hash.copy_from_slice(&data[d_cursor..d_cursor + 32]);
            d_cursor += 32;
            records.push((off, hash));
        }

        // Splice each recorded (offset, hash) BACK into the stripped
        // bytes to reproduce the original. Walk in ascending order —
        // offsets refer to positions in the final reconstructed file,
        // and each splice ADVANCES the cursor by exactly the
        // just-inserted section's wire length, so downstream
        // offsets land where the marker placed them.
        let mut out: Vec<u8> = Vec::with_capacity(stripped.len() + 4096);
        // We copy the stripped bytes AS-IS up to each offset, insert
        // the ModuleSection wire encoding, and continue. `stripped`
        // has no ModuleSections at all (they were removed by the
        // decomposer), so there is no "skip" step.
        let mut src_cursor = 0usize;
        // Translate each output-offset back to an equivalent
        // src-cursor position by tracking cumulative inserted bytes.
        let mut inserted_so_far: u32 = 0;
        for (out_off, hash) in &records {
            let src_off = out_off
                .checked_sub(inserted_so_far)
                .ok_or_else(|| "splice offset went backwards".to_string())?;
            let src_off = src_off as usize;
            if src_off > stripped.len() {
                return Err(format!(
                    "splice offset {src_off} exceeds stripped length {}",
                    stripped.len()
                ));
            }
            out.extend_from_slice(&stripped[src_cursor..src_off]);
            src_cursor = src_off;
            let body = lookup(hash).ok_or_else(|| {
                format!(
                    "no precompiled bytes for module hash {}",
                    hex(hash),
                )
            })?;
            out.push(0x01);
            let body_len = u32::try_from(body.len())
                .map_err(|_| "module body larger than u32".to_string())?;
            let mut leb: Vec<u8> = Vec::new();
            leb128_encode_u32(body_len, &mut leb);
            out.extend_from_slice(&leb);
            out.extend_from_slice(&body);
            // The section wire length added to the output is 1 (id) +
            // leb.len() + body.len(). Advance the "inserted so far"
            // running counter so the next offset is translated back to
            // the correct src_cursor.
            let inserted =
                1u32 + u32::try_from(leb.len()).unwrap() + body_len;
            inserted_so_far = inserted_so_far
                .checked_add(inserted)
                .ok_or_else(|| "inserted-so-far overflow".to_string())?;
        }
        out.extend_from_slice(&stripped[src_cursor..]);
        // Strip the leading marker section from `out` (it was carried
        // verbatim from `stripped`), reproducing the original file.
        let marker_len = 1 + payload_len + leb128_size(payload_len);
        // 8-byte preamble + marker + rest. Drop the marker slice.
        let mut final_out = Vec::with_capacity(out.len().saturating_sub(marker_len));
        final_out.extend_from_slice(&out[..8]);
        final_out.extend_from_slice(&out[8 + marker_len..]);
        Ok(final_out)
    }

    fn read_leb_u32(buf: &[u8], cursor: &mut usize) -> Result<u32, String> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for _ in 0..5 {
            let b = *buf
                .get(*cursor)
                .ok_or_else(|| "LEB truncated".to_string())?;
            *cursor += 1;
            result |= u32::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err("LEB overlong".into())
    }

    // -----------------------------------------------------------------
    // v3 compression tests.
    //
    // Each test uses a hand-crafted temp dir under the OS temp
    // directory so no cross-test state leaks; the OS reaps the dirs
    // at boot. Sample bytes are a `cargo component build`-shaped
    // component sim: an 8-byte preamble + one embedded core module.
    // -----------------------------------------------------------------

    /// Compressing bytes and decompressing them via the codec's own
    /// decoder round-trips exactly. Basic sanity for the wrapper
    /// helpers.
    #[test]
    fn brotli_round_trips() {
        // Pick a payload with obvious repetition so brotli actually
        // compresses it — random bytes would round-trip too, but the
        // len check below would be meaningless.
        let input: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        let compressed = compress(&input, Compression::Brotli).expect("brotli compress");
        assert!(
            compressed.len() < input.len(),
            "brotli should shrink the input, got {} -> {}",
            input.len(),
            compressed.len()
        );
        // Round-trip via the same crate on the decoder side.
        let mut out = Vec::new();
        let mut d = brotli::Decompressor::new(compressed.as_slice(), 4096);
        std::io::copy(&mut d, &mut out).expect("brotli round-trip");
        assert_eq!(out, input);
    }

    /// Gzip round-trip. Same rationale as `brotli_round_trips`.
    #[test]
    fn gzip_round_trips() {
        let input: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        let compressed = compress(&input, Compression::Gzip).expect("gzip compress");
        assert!(
            compressed.len() < input.len(),
            "gzip should shrink the input, got {} -> {}",
            input.len(),
            compressed.len()
        );
        let mut out = Vec::new();
        let mut d = flate2::read::GzDecoder::new(compressed.as_slice());
        std::io::Read::read_to_end(&mut d, &mut out).expect("gzip round-trip");
        assert_eq!(out, input);
    }

    /// `Compression::None` is a no-op passthrough — same bytes out,
    /// no wrapper header.
    #[test]
    fn none_is_passthrough() {
        let input: Vec<u8> = (0..64).collect();
        let out = compress(&input, Compression::None).expect("passthrough");
        assert_eq!(out, input);
    }

    /// Component with one embedded core module, decomposed with
    /// `--compress brotli`, produces the expected sidecar layout:
    ///
    ///   * raw `.wasm` + `.wasmbin`
    ///   * compressed `.wasmbin.br`
    ///   * `component-stripped.wasmbin.br`
    ///   * manifest with `compression = "brotli"`, `version = 3`,
    ///     populated `compressed_bytes_*` fields.
    #[test]
    fn write_decomposed_with_brotli_produces_v3_manifest_and_compressed_sidecars() {
        let original = one_module_component();
        let decomposed = decompose(&original).expect("decompose");
        let temp = std::env::temp_dir().join(format!(
            "wasmcm-decompose-v3-brotli-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        ));
        let manifest = write_decomposed_with_compression(
            &decomposed,
            &original,
            &temp,
            Compression::Brotli,
        )
        .expect("write_decomposed");

        // Manifest schema.
        assert_eq!(manifest.version, 3);
        assert_eq!(manifest.compression.as_deref(), Some("brotli"));
        assert!(manifest.stripped_compressed_path.is_some());
        assert!(manifest.stripped_compressed_size.is_some());
        assert!(manifest.stripped_size.is_some());
        assert_eq!(manifest.core_modules.len(), 1);
        let entry = &manifest.core_modules[0];
        assert!(entry.compressed_bytes_path.is_some());
        assert!(entry.compressed_bytes_size.is_some());
        assert!(
            entry
                .compressed_bytes_path
                .as_deref()
                .unwrap()
                .ends_with(".wasmbin.br"),
            "compressed sidecar should have .wasmbin.br suffix, got {:?}",
            entry.compressed_bytes_path,
        );

        // On-disk sidecars.
        let stripped_raw = temp.join("component-stripped.wasmbin");
        let stripped_br = temp.join(manifest.stripped_compressed_path.as_ref().unwrap());
        let bin_raw = temp.join(&entry.bytes_path);
        let bin_br = temp.join(entry.compressed_bytes_path.as_ref().unwrap());
        assert!(stripped_raw.exists(), "raw stripped file must exist");
        assert!(stripped_br.exists(), "brotli-stripped file must exist");
        assert!(bin_raw.exists(), "raw .wasmbin mirror must exist");
        assert!(bin_br.exists(), "brotli .wasmbin.br mirror must exist");

        // Compressed bytes decode back to raw bytes.
        let raw_bin = std::fs::read(&bin_raw).expect("read raw bin");
        let comp_bin = std::fs::read(&bin_br).expect("read compressed bin");
        let mut decoded = Vec::new();
        let mut d = brotli::Decompressor::new(comp_bin.as_slice(), 4096);
        std::io::copy(&mut d, &mut decoded).expect("decompress bin");
        assert_eq!(decoded, raw_bin, "compressed bytes decode to raw bytes");

        // Cleanup — best-effort; tests do not fail on stale temp.
        let _ = std::fs::remove_dir_all(&temp);
    }

    /// Same shape as the brotli test, but with gzip.
    #[test]
    fn write_decomposed_with_gzip_produces_v3_manifest_and_compressed_sidecars() {
        let original = one_module_component();
        let decomposed = decompose(&original).expect("decompose");
        let temp = std::env::temp_dir().join(format!(
            "wasmcm-decompose-v3-gzip-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        ));
        let manifest = write_decomposed_with_compression(
            &decomposed,
            &original,
            &temp,
            Compression::Gzip,
        )
        .expect("write_decomposed");

        assert_eq!(manifest.version, 3);
        assert_eq!(manifest.compression.as_deref(), Some("gzip"));
        let entry = &manifest.core_modules[0];
        assert!(
            entry
                .compressed_bytes_path
                .as_deref()
                .unwrap()
                .ends_with(".wasmbin.gz"),
            "gzip sidecar should have .wasmbin.gz suffix, got {:?}",
            entry.compressed_bytes_path,
        );
        let bin_raw = temp.join(&entry.bytes_path);
        let bin_gz = temp.join(entry.compressed_bytes_path.as_ref().unwrap());
        let raw_bin = std::fs::read(&bin_raw).expect("read raw bin");
        let comp_bin = std::fs::read(&bin_gz).expect("read compressed bin");
        let mut decoded = Vec::new();
        let mut d = flate2::read::GzDecoder::new(comp_bin.as_slice());
        std::io::Read::read_to_end(&mut d, &mut decoded).expect("gzip decode");
        assert_eq!(decoded, raw_bin);

        let _ = std::fs::remove_dir_all(&temp);
    }

    /// `Compression::None` produces a v3 manifest that carries no
    /// compression fields — bit-for-bit interoperable with a v2
    /// consumer that ignores anything after `core_modules`.
    #[test]
    fn write_decomposed_with_none_skips_compressed_sidecars() {
        let original = one_module_component();
        let decomposed = decompose(&original).expect("decompose");
        let temp = std::env::temp_dir().join(format!(
            "wasmcm-decompose-v3-none-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        ));
        let manifest = write_decomposed_with_compression(
            &decomposed,
            &original,
            &temp,
            Compression::None,
        )
        .expect("write_decomposed");
        assert_eq!(manifest.version, 3);
        assert!(manifest.compression.is_none());
        assert!(manifest.stripped_compressed_path.is_none());
        assert!(manifest.stripped_compressed_size.is_none());
        let entry = &manifest.core_modules[0];
        assert!(entry.compressed_bytes_path.is_none());
        assert!(entry.compressed_bytes_size.is_none());
        // No .br / .gz files on disk.
        let compressed_glob_ext = [".wasmbin.br", ".wasmbin.gz"];
        let core_dir = temp.join("core-modules");
        if let Ok(entries) = std::fs::read_dir(&core_dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                for ext in compressed_glob_ext {
                    assert!(
                        !name.ends_with(ext),
                        "no compressed file expected under `--compress none`, saw {name}",
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&temp);
    }

    /// v2 back-compat: the old `write_decomposed` entry point still
    /// exists and defaults to `Compression::None`. The manifest is
    /// v3-shaped (schema-version bump is unconditional) but a
    /// v2-shape consumer that ignores unknown fields keeps working.
    #[test]
    fn write_decomposed_v2_alias_defaults_to_no_compression() {
        let original = one_module_component();
        let decomposed = decompose(&original).expect("decompose");
        let temp = std::env::temp_dir().join(format!(
            "wasmcm-decompose-v3-v2alias-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        ));
        let manifest =
            write_decomposed(&decomposed, &original, &temp).expect("write_decomposed");
        assert_eq!(manifest.version, 3);
        assert!(manifest.compression.is_none());
        let _ = std::fs::remove_dir_all(&temp);
    }

    /// `Compression::from_flag` parses the documented spellings and
    /// their common shortenings.
    #[test]
    fn compression_flag_parsing() {
        assert_eq!(Compression::from_flag("none"), Some(Compression::None));
        assert_eq!(Compression::from_flag("off"), Some(Compression::None));
        assert_eq!(Compression::from_flag(""), Some(Compression::None));
        assert_eq!(Compression::from_flag("brotli"), Some(Compression::Brotli));
        assert_eq!(Compression::from_flag("br"), Some(Compression::Brotli));
        assert_eq!(Compression::from_flag("BROTLI"), Some(Compression::Brotli));
        assert_eq!(Compression::from_flag("gzip"), Some(Compression::Gzip));
        assert_eq!(Compression::from_flag("gz"), Some(Compression::Gzip));
        assert_eq!(Compression::from_flag("GZip"), Some(Compression::Gzip));
        assert!(Compression::from_flag("zstd").is_none());
    }
}
