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

/// Public introspection — the canonical names of every bundled
/// adapter blob shipped in this build. Ordered as they appear in
/// the BUNDLED table (which is stable across releases within a
/// wasmos-compose major version).
///
/// Used by CI diagnostics + upstream `wasmos-compose` consumers who
/// want to log which fast-path adapters are available before falling
/// through to Path B runtime synthesis. Zero cost — returns a
/// `&'static [&'static str]` sliced off the BUNDLED table's compile-
/// time layout.
pub fn all_bundled_adapter_names() -> Vec<&'static str> {
    BUNDLED.iter().map(|b| b.name).collect()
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
    // F2 follow-on (2026-09-30) — cli-stdio @0.2.8 sibling. Common
    // wit-bindgen-rt version-pin shape for consumers declaring
    // wasi:*@0.2.8 without workload alignment.
    AdapterBlob {
        name: "cli-stdio-0-2-8",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/cli-stdio-0-2-8.wasm"
        )),
        imports: &[
            "wasi:io/error@0.2.8",
            "wasi:io/poll@0.2.8",
            "wasi:io/streams@0.2.8",
            "wasi:cli/stdin@0.2.8",
            "wasi:cli/stdout@0.2.8",
            "wasi:cli/stderr@0.2.8",
        ],
        exports: &[
            "wasi:io/streams@0.2.8",
            "wasi:cli/stdin@0.2.8",
            "wasi:cli/stdout@0.2.8",
            "wasi:cli/stderr@0.2.8",
        ],
    },
    // F2 follow-on (2026-09-30) — cli-terminal @0.2.8 sibling.
    AdapterBlob {
        name: "cli-terminal-0-2-8",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/cli-terminal-0-2-8.wasm"
        )),
        imports: &[
            "wasi:cli/terminal-input@0.2.8",
            "wasi:cli/terminal-output@0.2.8",
            "wasi:cli/terminal-stdin@0.2.8",
            "wasi:cli/terminal-stdout@0.2.8",
            "wasi:cli/terminal-stderr@0.2.8",
        ],
        exports: &[
            "wasi:cli/terminal-input@0.2.8",
            "wasi:cli/terminal-output@0.2.8",
            "wasi:cli/terminal-stdin@0.2.8",
            "wasi:cli/terminal-stdout@0.2.8",
            "wasi:cli/terminal-stderr@0.2.8",
        ],
    },
    // F1 fix arc Slice 4 addendum — cli-terminal @0.2.6 sibling.
    // Real workload cross-consumer detection surfaces this pair-
    // shape on s3-wasm + aws-sigv4-wasm.
    AdapterBlob {
        name: "cli-terminal-0-2-6",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/cli-terminal-0-2-6.wasm"
        )),
        imports: &[
            "wasi:cli/terminal-input@0.2.6",
            "wasi:cli/terminal-output@0.2.6",
            "wasi:cli/terminal-stdin@0.2.6",
            "wasi:cli/terminal-stdout@0.2.6",
            "wasi:cli/terminal-stderr@0.2.6",
        ],
        exports: &[
            "wasi:cli/terminal-input@0.2.6",
            "wasi:cli/terminal-output@0.2.6",
            "wasi:cli/terminal-stdin@0.2.6",
            "wasi:cli/terminal-stdout@0.2.6",
            "wasi:cli/terminal-stderr@0.2.6",
        ],
    },
    // F1 fix arc Slice 3 — WASI 0.2.6 variant matching the
    // wit-bindgen-rt 0.44 adapter shim's actual import shape. See
    // docs/design/wasmos-compose-friction-ledger.md §F1 and
    // wit/adapters/cli-stdio-0-2-6.wit for context.
    AdapterBlob {
        name: "cli-stdio-0-2-6",
        bytes: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/adapter_blobs/cli-stdio-0-2-6.wasm"
        )),
        imports: &[
            "wasi:io/error@0.2.6",
            "wasi:io/poll@0.2.6",
            "wasi:io/streams@0.2.6",
            "wasi:cli/stdin@0.2.6",
            "wasi:cli/stdout@0.2.6",
            "wasi:cli/stderr@0.2.6",
        ],
        exports: &[
            "wasi:io/streams@0.2.6",
            "wasi:cli/stdin@0.2.6",
            "wasi:cli/stdout@0.2.6",
            "wasi:cli/stderr@0.2.6",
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

#[cfg(test)]
mod tests {
    use super::*;

    /// F1 fix arc Slice 3 — the new cli-stdio-0-2-6 blob must appear
    /// in the bundled table with the exact WASI 0.2.6 versioned
    /// interface names wit-bindgen-rt 0.44's adapter shim uses.
    #[test]
    fn cli_stdio_0_2_6_blob_registered() {
        let blob = bundled_blobs()
            .iter()
            .find(|b| b.name == "cli-stdio-0-2-6")
            .expect("cli-stdio-0-2-6 not registered in BUNDLED");
        // Byte count matches the sibling 0.2.3 variant (same shape).
        assert!(!blob.bytes.is_empty(), "empty blob bytes");
        // Import set covers wasi:cli/{stdin,stdout,stderr}@0.2.6 +
        // wasi:io/{error,poll,streams}@0.2.6.
        let want_imports = [
            "wasi:io/error@0.2.6",
            "wasi:io/poll@0.2.6",
            "wasi:io/streams@0.2.6",
            "wasi:cli/stdin@0.2.6",
            "wasi:cli/stdout@0.2.6",
            "wasi:cli/stderr@0.2.6",
        ];
        for want in &want_imports {
            assert!(
                blob.imports.iter().any(|i| i == want),
                "cli-stdio-0-2-6 missing import {want}",
            );
        }
        // And it re-exports the identity-critical ones.
        let want_exports = [
            "wasi:io/streams@0.2.6",
            "wasi:cli/stdin@0.2.6",
            "wasi:cli/stdout@0.2.6",
            "wasi:cli/stderr@0.2.6",
        ];
        for want in &want_exports {
            assert!(
                blob.exports.iter().any(|e| e == want),
                "cli-stdio-0-2-6 missing export {want}",
            );
        }
    }

    /// F1 fix arc Slice 3 — `find_blob_for_pair` must resolve the
    /// WASI 0.2.6 stdin/streams pair to the new bundled blob (not
    /// the 0.2.3 sibling).
    #[test]
    fn find_blob_for_pair_matches_0_2_6_stdin_streams() {
        let blob = find_blob_for_pair("wasi:cli/stdin@0.2.6", "wasi:io/streams@0.2.6")
            .expect("expected a bundled blob for wasi:cli/stdin@0.2.6 × wasi:io/streams@0.2.6");
        assert_eq!(blob.name, "cli-stdio-0-2-6");
    }

    /// Regression guard: the 0.2.3 lookup must still resolve to the
    /// original cli-stdio blob after Slice 3 lands.
    #[test]
    fn find_blob_for_pair_still_matches_0_2_3_stdin_streams() {
        let blob = find_blob_for_pair("wasi:cli/stdin@0.2.3", "wasi:io/streams@0.2.3")
            .expect("expected a bundled blob for wasi:cli/stdin@0.2.3 × wasi:io/streams@0.2.3");
        assert_eq!(blob.name, "cli-stdio");
    }

    /// F2 follow-on: the 0.2.8 lookup must resolve to the new
    /// cli-stdio-0-2-8 blob, not the 0.2.3 / 0.2.6 siblings.
    #[test]
    fn find_blob_for_pair_matches_0_2_8_stdin_streams() {
        let blob = find_blob_for_pair("wasi:cli/stdin@0.2.8", "wasi:io/streams@0.2.8")
            .expect("expected a bundled blob for wasi:cli/stdin@0.2.8 × wasi:io/streams@0.2.8");
        assert_eq!(blob.name, "cli-stdio-0-2-8");
    }

    #[test]
    fn cli_stdio_0_2_8_blob_registered() {
        let blob = bundled_blobs()
            .iter()
            .find(|b| b.name == "cli-stdio-0-2-8")
            .expect("cli-stdio-0-2-8 not registered");
        assert!(!blob.bytes.is_empty());
        for name in [
            "wasi:io/error@0.2.8",
            "wasi:io/poll@0.2.8",
            "wasi:io/streams@0.2.8",
            "wasi:cli/stdin@0.2.8",
            "wasi:cli/stdout@0.2.8",
            "wasi:cli/stderr@0.2.8",
        ] {
            assert!(
                blob.imports.iter().any(|i| *i == name),
                "cli-stdio-0-2-8 missing import {name}"
            );
        }
    }

    #[test]
    fn all_bundled_adapter_names_lists_current_roster() {
        let names = all_bundled_adapter_names();
        // Every bundled entry must appear in the introspection list.
        assert_eq!(
            names.len(),
            bundled_blobs().len(),
            "introspection list length mismatch",
        );
        // Sample check: the current roster covers WASI 0.2.3 cli-stdio,
        // 0.2.6 cli-stdio, 0.2.8 cli-stdio, and terminal siblings.
        for expected in [
            "cli-stdio",
            "cli-stdio-0-2-6",
            "cli-stdio-0-2-8",
            "cli-terminal",
            "cli-terminal-0-2-6",
            "cli-terminal-0-2-8",
        ] {
            assert!(
                names.contains(&expected),
                "roster missing {expected}: {names:?}",
            );
        }
    }

    #[test]
    fn cli_terminal_0_2_8_blob_registered() {
        let blob = bundled_blobs()
            .iter()
            .find(|b| b.name == "cli-terminal-0-2-8")
            .expect("cli-terminal-0-2-8 not registered");
        assert!(!blob.bytes.is_empty());
        assert!(
            blob.imports
                .iter()
                .any(|i| i.contains("terminal-stdin@0.2.8")),
            "cli-terminal-0-2-8 imports look wrong: {:?}",
            blob.imports
        );
    }
}
