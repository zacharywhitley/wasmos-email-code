//! Pre-compiled adapter component blobs shipped with wac-graph.
//!
//! Each entry pairs a small canonical name (`"http-streams"`,
//! `"cli-stdio"`, …) with the raw component bytes emitted by
//! `build.rs`.  See `docs/adapter-synthesis.md` for the design; each
//! blob's outer world imports and re-exports the interfaces of one
//! cross-import `use`-conflict class so wac-graph can insert the
//! blob between a wasi-shaped provider and a consumer whose WIT
//! carries `use wasi:io/streams.…` refs.
//!
//! The blobs are produced from `wit/adapters/*.wit` at build time via
//! `wit_component::dummy_module` + `ComponentEncoder`.  A blob's
//! exports are dummy shim implementations — they type-check identically
//! to a pass-through but trap if actually invoked at runtime.  The
//! immediate goal is unblocking `wasm-tools validate` on compositions
//! that hit the resource-identity trap; a follow-on can replace the
//! shim implementation with a real forwarding module.
//!
//! # Adding a new pair
//!
//! 1. Add `wit/adapters/<name>.wit` declaring the world.
//! 2. Add a `WORLD_INTERFACES` entry naming the world's imports (as
//!    versioned `pkg:iface@ver` strings — the world's `import` list).
//! 3. Rebuild — `build.rs` picks up the new `.wit` automatically.

/// Descriptor for one bundled adapter blob.
///
/// `imports` is the versioned name-set the blob's outer world imports
/// (and re-exports for the ones consumers demand identity for).
/// Detection uses this to match a conflict `(using_import,
/// used_import)` tuple against the blob's coverage.
pub(crate) struct AdapterBlob {
    /// Canonical name — the `wit/adapters/<name>.wit` stem.  Also
    /// used as the registered package name inside a
    /// [`CompositionGraph`].
    pub name: &'static str,
    /// Raw component bytes.
    pub bytes: &'static [u8],
    /// The versioned import names the adapter's outer world declares.
    /// A conflict is served by this blob when both the `using_import`
    /// and `used_import` names appear here.
    pub imports: &'static [&'static str],
    /// The versioned export names the adapter's outer world declares.
    /// The rewiring pass creates one alias per export and routes the
    /// consumer's matching argument through it.
    pub exports: &'static [&'static str],
}

/// The bundled adapter blobs shipped with this crate.
///
/// Order matters only for determinism during detection — the first
/// match wins for a given conflict, so more-specific pairs should
/// come before broader ones when overlap exists.
pub(crate) fn bundled_blobs() -> &'static [AdapterBlob] {
    &BUNDLED
}

/// Compile-time table.  Byte slices come from `include_bytes!` on the
/// build-script-emitted files under `$OUT_DIR/adapter_blobs/`.
static BUNDLED: &[AdapterBlob] = &[
    AdapterBlob {
        name: "http-streams",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/http-streams.wasm"
        )),
        imports: &[
            "wasi:io/error@0.2.3",
            "wasi:io/poll@0.2.3",
            "wasi:io/streams@0.2.3",
            "wasi:clocks/monotonic-clock@0.2.3",
            "wasi:http/types@0.2.3",
        ],
        exports: &[
            "wasi:io/streams@0.2.3",
            "wasi:http/types@0.2.3",
        ],
    },
    AdapterBlob {
        name: "http-outgoing",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/http-outgoing.wasm"
        )),
        imports: &[
            "wasi:io/error@0.2.3",
            "wasi:io/poll@0.2.3",
            "wasi:io/streams@0.2.3",
            "wasi:clocks/monotonic-clock@0.2.3",
            "wasi:http/types@0.2.3",
            "wasi:http/outgoing-handler@0.2.3",
        ],
        exports: &[
            "wasi:http/types@0.2.3",
            "wasi:http/outgoing-handler@0.2.3",
        ],
    },
    AdapterBlob {
        name: "cli-stdio",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/cli-stdio.wasm"
        )),
        imports: &[
            "wasi:io/error@0.2.3",
            "wasi:io/poll@0.2.3",
            "wasi:io/streams@0.2.3",
            "wasi:cli/stdin@0.2.3",
            "wasi:cli/stdout@0.2.3",
            "wasi:cli/stderr@0.2.3",
        ],
        exports: &[
            "wasi:io/streams@0.2.3",
            "wasi:cli/stdin@0.2.3",
            "wasi:cli/stdout@0.2.3",
            "wasi:cli/stderr@0.2.3",
        ],
    },
    AdapterBlob {
        name: "filesystem-streams",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/filesystem-streams.wasm"
        )),
        imports: &[
            "wasi:io/error@0.2.3",
            "wasi:io/poll@0.2.3",
            "wasi:io/streams@0.2.3",
            "wasi:clocks/wall-clock@0.2.3",
            "wasi:filesystem/types@0.2.3",
            "wasi:filesystem/preopens@0.2.3",
        ],
        exports: &[
            "wasi:io/streams@0.2.3",
            "wasi:filesystem/types@0.2.3",
            "wasi:filesystem/preopens@0.2.3",
        ],
    },
    AdapterBlob {
        name: "cli-terminal",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/cli-terminal.wasm"
        )),
        imports: &[
            "wasi:cli/terminal-input@0.2.3",
            "wasi:cli/terminal-output@0.2.3",
            "wasi:cli/terminal-stdin@0.2.3",
            "wasi:cli/terminal-stdout@0.2.3",
            "wasi:cli/terminal-stderr@0.2.3",
        ],
        exports: &[
            "wasi:cli/terminal-input@0.2.3",
            "wasi:cli/terminal-output@0.2.3",
            "wasi:cli/terminal-stdin@0.2.3",
            "wasi:cli/terminal-stdout@0.2.3",
            "wasi:cli/terminal-stderr@0.2.3",
        ],
    },
];

/// Find the first blob whose `imports` set covers BOTH the
/// `using_import` and `used_import` versioned names of a detected
/// conflict.  Returns `None` when no bundled blob matches — the
/// caller should log a diagnostic and let the encoder proceed
/// unmodified (validation will then fail with the original
/// resource-identity error, which is still an improvement over
/// silently emitting wrong bytes).
pub(crate) fn find_blob_for_pair(using_import: &str, used_import: &str) -> Option<&'static AdapterBlob> {
    for blob in BUNDLED.iter() {
        let has_using = blob.imports.iter().any(|i| *i == using_import);
        let has_used = blob.imports.iter().any(|i| *i == used_import);
        if has_using && has_used {
            return Some(blob);
        }
    }
    None
}
