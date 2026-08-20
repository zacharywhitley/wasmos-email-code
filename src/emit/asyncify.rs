//! wasm-opt / Asyncify transform pass (Phase B PR 3).
//!
//! Runs Binaryen's `--asyncify` pass over a core-wasm module so that
//! hosts without JSPI can still service suspending imports by
//! unwinding / rewinding a per-instance state machine.
//!
//! ## Feature gate
//!
//! The compiled-in Binaryen path is behind the crate-level `asyncify`
//! cargo feature. When the feature is off, [`transform_bytes`] on the
//! crate path returns a `bail!` explaining how to opt in. The heavy
//! C++ build cost of the `wasm-opt` crate stays out of the default
//! dependency graph.
//!
//! ## Escape hatch: `WIT_JS_BINDGEN_WASM_OPT`
//!
//! If the env var `WIT_JS_BINDGEN_WASM_OPT` is set to a non-empty
//! string (a path, or a bare name resolvable on `$PATH`), the
//! transform shells out to that binary instead of invoking the
//! embedded Binaryen library. Useful in CI where a system
//! `wasm-opt` is already available and the extra ~60 s C++ build
//! is unwelcome, and as a debugging seam for pinning a specific
//! Binaryen release. The shell path is always compiled, feature or
//! no.
//!
//! ## Pipeline: optimize → asyncify → optimize
//!
//! Two `-O2` invocations bracketing one `Pass::Asyncify`. The first
//! is folded into the Asyncify invocation because
//! `OptimizationOptions::new_opt_level_2()` seeds the default -O2
//! pass list *before* any explicitly-added pass, so a single
//! `new_opt_level_2().add_pass(Asyncify)` call runs `-O2` then
//! Asyncify. The second invocation is a plain `-O2` that cleans up
//! the state-machine bookkeeping Asyncify just inserted — without
//! it the transformed module carries a lot of dead branches and
//! bloated locals.
//!
//! ## Wiring
//!
//! `transform_bytes` is not called from `emit_with_options` yet —
//! that is the emit-integration cluster's job (see
//! `docs/design-async-phase-b.md` §"wasm-opt integration"). This
//! PR lands the transform primitive in isolation so its cost model,
//! feature flag, and env escape hatch can be reviewed on their own.

use anyhow::{bail, Result};

use super::EmitOptions;

/// Transform `bytes` (a core-wasm module) through the Asyncify pass,
/// producing a new module in which every function reachable from
/// `async_imports` has been instrumented with unwind / rewind state
/// machinery.
///
/// `async_imports` is a flat list of `"module.name"` strings that
/// `wasm-opt` accepts as a comma-joined argument to
/// `--pass-arg=asyncify-imports@<list>`; deduplication and ordering
/// are the caller's responsibility.
///
/// `opts` is currently unused apart from the emit-integration cluster's
/// future knobs (e.g. `asyncify_ignore_indirect`); the parameter is
/// present now to keep the call site stable when those land.
pub fn transform_bytes(
    bytes: &[u8],
    async_imports: &[String],
    opts: &EmitOptions,
) -> Result<Vec<u8>> {
    // Escape hatch wins over the crate path. Empty string counts as
    // "unset" so a CI env file that scrubs the var with `VAR=` still
    // falls through to the compiled-in Binaryen (or its bail! stub).
    match std::env::var("WIT_JS_BINDGEN_WASM_OPT") {
        Ok(bin) if !bin.is_empty() => transform_via_shell(&bin, bytes, async_imports, opts),
        _ => transform_via_crate(bytes, async_imports, opts),
    }
}

// ---------------------------------------------------------------------------
// Crate path — behind `feature = "asyncify"`.
// ---------------------------------------------------------------------------

#[cfg(feature = "asyncify")]
fn transform_via_crate(
    bytes: &[u8],
    async_imports: &[String],
    _opts: &EmitOptions,
) -> Result<Vec<u8>> {
    use anyhow::Context;
    use std::io::Write;
    use tempfile::NamedTempFile;
    use wasm_opt::{OptimizationOptions, Pass};

    // Three tempfiles — input, mid (post-asyncify), out (post-cleanup).
    // Handles held alive until *after* the final `std::fs::read`
    // returns; on Windows `NamedTempFile::drop` can race a still-open
    // wasm-opt handle if we drop earlier. Report 1 §3.5.
    let mut inp = NamedTempFile::new().context("asyncify: create tempfile (input)")?;
    inp.write_all(bytes)
        .context("asyncify: write input tempfile")?;
    inp.flush().ok();
    let mid = NamedTempFile::new().context("asyncify: create tempfile (mid)")?;
    let out = NamedTempFile::new().context("asyncify: create tempfile (out)")?;

    // Invocation 1: default -O2 pass set (runs before Asyncify) plus
    // Asyncify itself. `new_opt_level_2` seeds `add_default_passes =
    // true`, so the -O2 passes run first, then Asyncify appends to
    // the pass list.
    let mut opt1 = OptimizationOptions::new_opt_level_2();
    opt1.add_pass(Pass::Asyncify);
    // Report 1 §2 verifies the correct method is `set_pass_arg`
    // (not `add_pass_arg` — that name does not exist on
    // `OptimizationOptions`). The backing store is a `HashMap<String,
    // String>` keyed on pass-arg name, so a repeat `set_pass_arg`
    // call would overwrite; wasm-opt takes `asyncify-imports` as a
    // single comma-joined list, which is exactly the intended shape.
    let joined = async_imports.join(",");
    opt1.set_pass_arg("asyncify-imports", &joined);
    opt1.run(inp.path(), mid.path())
        .context("asyncify: wasm-opt -O2 --asyncify failed")?;

    // Invocation 2: clean-up -O2. Optimises the state-machine code
    // Asyncify just inserted.
    let opt2 = OptimizationOptions::new_opt_level_2();
    opt2.run(mid.path(), out.path())
        .context("asyncify: post-asyncify -O2 failed")?;

    let bytes_out =
        std::fs::read(out.path()).context("asyncify: read post-transform tempfile")?;

    // Explicit drops in reverse order — see the Windows note above.
    drop(out);
    drop(mid);
    drop(inp);

    Ok(bytes_out)
}

#[cfg(not(feature = "asyncify"))]
fn transform_via_crate(
    _bytes: &[u8],
    _async_imports: &[String],
    _opts: &EmitOptions,
) -> Result<Vec<u8>> {
    bail!(
        "asyncify: the compiled-in Binaryen path requires building \
         wit-js-bindgen with `--features asyncify`. Alternatively, \
         set the WIT_JS_BINDGEN_WASM_OPT env var to a system \
         `wasm-opt` binary path."
    )
}

// ---------------------------------------------------------------------------
// Shell path — always compiled, no feature gate.
// ---------------------------------------------------------------------------

fn transform_via_shell(
    bin: &str,
    bytes: &[u8],
    async_imports: &[String],
    _opts: &EmitOptions,
) -> Result<Vec<u8>> {
    use anyhow::Context;
    use std::io::Write;
    use std::process::Command;
    use tempfile::NamedTempFile;

    let mut inp = NamedTempFile::new().context("asyncify(shell): tempfile (input)")?;
    inp.write_all(bytes)
        .context("asyncify(shell): write input")?;
    inp.flush().ok();
    let mid = NamedTempFile::new().context("asyncify(shell): tempfile (mid)")?;
    let out = NamedTempFile::new().context("asyncify(shell): tempfile (out)")?;

    // Invocation 1: -O2 + --asyncify + --pass-arg=asyncify-imports@<list>
    let joined = async_imports.join(",");
    let s1 = Command::new(bin)
        .arg(inp.path())
        .arg("-o")
        .arg(mid.path())
        .arg("-O2")
        .arg("--asyncify")
        .arg(format!("--pass-arg=asyncify-imports@{}", joined))
        .status()
        .with_context(|| format!("asyncify(shell): failed to spawn `{bin}`"))?;
    if !s1.success() {
        bail!("asyncify(shell): `{bin}` -O2 --asyncify exited with {s1}");
    }

    // Invocation 2: -O2 clean-up.
    let s2 = Command::new(bin)
        .arg(mid.path())
        .arg("-o")
        .arg(out.path())
        .arg("-O2")
        .status()
        .with_context(|| format!("asyncify(shell): failed to spawn `{bin}` for post-pass"))?;
    if !s2.success() {
        bail!("asyncify(shell): `{bin}` post-asyncify -O2 exited with {s2}");
    }

    let bytes_out =
        std::fs::read(out.path()).context("asyncify(shell): read post-transform tempfile")?;

    drop(out);
    drop(mid);
    drop(inp);

    Ok(bytes_out)
}

// ---------------------------------------------------------------------------
// PR3.5c — public prepare-asyncify helper (feature-gated on `asyncify`).
//
// Callers of the Consumer / Implementer emit sides do not own the wasm
// bytes; the transpile-role pipeline runs `wasm-opt --asyncify` in
// place. `prepare_component_asyncify` mirrors that pipeline as a
// standalone library entry point so those callers can ship an
// already-instrumented module (see `wit-js-bindgen prepare-asyncify`).
// ---------------------------------------------------------------------------

/// Run the same allow-list-driven `wasm-opt --asyncify` transform that
/// the transpile role runs in place, against `bytes` (either a
/// component or a raw core module). Returns the transformed bytes
/// suitable for `WebAssembly.compile` / `WebAssembly.instantiate` on
/// hosts without JSPI.
///
/// `async_imports` is a list of WIT-space specs in the same grammar
/// [`AsyncImports::from_specs`] accepts (`pkg:ns/iface@ver#fn`,
/// `pkg:ns/iface@ver`, or a bare freestanding function name). The
/// helper parses them into an [`AsyncImports`] matcher, walks the
/// component's wiring to derive the concrete `(mod.field)` wire-name
/// allow-list, then runs the pipeline per core module.
///
/// Behaviour matrix:
///
/// - `async_imports` empty → returns `bytes.to_vec()` unchanged.
///   Locks the fail-soft discipline the transpile role uses.
/// - Input is a component (`\0asm 0x0d 00 …`) → walks each core
///   module, transforms in place, splices back into the outer bytes
///   with a fresh LEB128 length prefix. Nested-component ModuleSection
///   entries are supported to the extent the walker sees them; the
///   splice keeps the section-id byte verbatim.
/// - Input is a raw core module (`\0asm 0x01 00 …`) → transforms in
///   place with the caller-supplied specs treated as wire names
///   (matcher runs against `$root.<spec>` for bare names, else the
///   spec is used verbatim). No wiring walk is possible; the matcher
///   simply passes the specs through as the allow-list.
///
/// # Errors
///
/// - Bytes are neither a component nor a core module.
/// - The walker rejects the component (see [`WalkError`]).
/// - `wasm-opt` fails (Binaryen error) — surfaced as the underlying
///   [`transform_bytes`] error, with the module's `(component_path,
///   index_in_component)` slot for triage.
///
/// # Feature gate
///
/// Requires the `asyncify` cargo feature (or a system `wasm-opt` on
/// `$WIT_JS_BINDGEN_WASM_OPT`); mirrors the transpile-role gate.
#[cfg(feature = "asyncify")]
pub fn prepare_component_asyncify(
    bytes: &[u8],
    async_imports: &[String],
    opts: &EmitOptions,
) -> Result<Vec<u8>> {
    use anyhow::Context;
    // Fail-soft: an empty spec list is a no-op, byte-identical.
    if async_imports.is_empty() {
        return Ok(bytes.to_vec());
    }

    // Detect raw core module vs component. The Component version is
    // 0x000d (little-endian at offset 4); a core module carries the
    // wasm 1.0 version 0x00000001. Any other prefix is unknown.
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        anyhow::bail!(
            "prepare-asyncify: input does not start with the wasm magic bytes"
        );
    }
    let is_component = bytes[6] != 0 || bytes[7] != 0;

    let matcher = crate::emit::async_imports::AsyncImports::from_specs(async_imports.iter())
        .context("prepare-asyncify: failed to parse async_imports specs")?;
    if matcher.is_empty() {
        return Ok(bytes.to_vec());
    }

    if !is_component {
        // Raw core module — no wiring walk; pass the specs through as
        // the allow-list (they must already be in `mod.field` shape).
        // Deterministic ordering via BTreeSet-equivalent sort.
        let mut names: Vec<String> = async_imports.to_vec();
        names.sort();
        names.dedup();
        return transform_bytes(bytes, &names, opts)
            .context("prepare-asyncify: transform_bytes failed on raw core module");
    }

    // Component input. Walk it, derive the wire-name allow-list from
    // the wiring, transform each core module, splice back into the
    // outer bytes with a fresh LEB128 length prefix.
    let allow = crate::emit::transpile::onlylist_from_wiring_public(bytes, &matcher)
        .context("prepare-asyncify: failed to derive Asyncify allow-list from wiring")?;
    if allow.is_empty() {
        // Nothing matched — no-op, byte-identical (parallels transpile's
        // fail-soft discipline on an empty allow-list).
        return Ok(bytes.to_vec());
    }

    let tree = crate::component::walk(bytes)
        .map_err(|e| anyhow::anyhow!("prepare-asyncify: component walker: {e}"))?;
    if tree.core_modules.is_empty() {
        return Ok(bytes.to_vec());
    }

    // Sort modules by absolute byte-range start so the splice cursor
    // moves monotonically through the outer component bytes.
    let mut modules: Vec<(usize, usize, Vec<u8>, Vec<u32>, u32)> = Vec::with_capacity(tree.core_modules.len());
    for m in &tree.core_modules {
        let transformed = transform_bytes(&m.bytes, &allow, opts)
            .with_context(|| format!(
                "prepare-asyncify: transform_bytes failed at scope {:?} slot {}",
                m.component_path, m.index_in_component
            ))?;
        modules.push((
            m.bytes_range_start,
            m.bytes_range_end,
            transformed,
            m.component_path.clone(),
            m.index_in_component,
        ));
    }
    modules.sort_by_key(|(start, _, _, _, _)| *start);

    // Guard: prepare-asyncify's splice only tracks the LEB length of
    // the ModuleSection itself, not the LEB length of any enclosing
    // ComponentSection. A nested-component module whose transformed
    // size differs from its original size would silently corrupt the
    // parent ComponentSection's length prefix. Bail rather than emit
    // corrupt bytes; the transpile role owns the multi-scope path.
    for (_, _, _, path, _) in &modules {
        if !path.is_empty() {
            anyhow::bail!(
                "prepare-asyncify: nested-component core modules are not yet \
                 supported (module at component_path={:?}). Compose without \
                 nested components, or use `--role=transpile` which handles \
                 the whole tree in one shot.",
                path
            );
        }
    }

    let mut out = Vec::with_capacity(bytes.len());
    let mut cursor = 0usize;
    for (range_start, range_end, transformed, _, _) in &modules {
        let orig_len = range_end - range_start;
        let orig_leb_size = leb128_size_u32(orig_len as u32);
        // Section header = 1 byte id + LEB128 length; check we can back
        // off by that many bytes without underflow.
        if *range_start < 1 + orig_leb_size {
            anyhow::bail!(
                "prepare-asyncify: module range {}..{} sits too close to \
                 file start to hold a section header (id + LEB{})",
                range_start,
                range_end,
                orig_leb_size,
            );
        }
        let section_start = *range_start - 1 - orig_leb_size;
        // Copy the outer bytes from cursor up to (but not including)
        // the section header.
        out.extend_from_slice(&bytes[cursor..section_start]);
        // Preserve the section id byte verbatim (`0x01` for a
        // component `core:module` section).
        out.push(bytes[section_start]);
        // Emit the new LEB length + transformed payload.
        leb128_encode_u32_into(transformed.len() as u32, &mut out);
        out.extend_from_slice(transformed);
        cursor = *range_end;
    }
    out.extend_from_slice(&bytes[cursor..]);
    Ok(out)
}

/// Feature-off stub — mirrors the `transform_bytes` bail-message shape
/// so `prepare-asyncify` (CLI or library) fails cleanly with the same
/// remediation instruction the transpile role does.
#[cfg(not(feature = "asyncify"))]
pub fn prepare_component_asyncify(
    _bytes: &[u8],
    _async_imports: &[String],
    _opts: &EmitOptions,
) -> Result<Vec<u8>> {
    bail!(
        "prepare-asyncify: the compiled-in Binaryen path requires building \
         wit-js-bindgen with `--features asyncify`. Alternatively, \
         set the WIT_JS_BINDGEN_WASM_OPT env var to a system \
         `wasm-opt` binary path."
    )
}

/// Minimal unsigned LEB128 encoder for u32 — inlined here rather than
/// pulling in `leb128` as a new dep for one call site. The transpile
/// role emits LEB via `wasm-encoder` transitively; the splice helper
/// only ever writes `<= 5` bytes.
#[cfg(feature = "asyncify")]
fn leb128_encode_u32_into(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

/// Byte count `leb128_encode_u32_into` will write for `v`. Used to
/// compute the section header offset in the original bytes.
#[cfg(feature = "asyncify")]
fn leb128_size_u32(mut v: u32) -> usize {
    let mut n = 1usize;
    v >>= 7;
    while v != 0 {
        n += 1;
        v >>= 7;
    }
    n
}

/// Detect whether any core module in the composed component declares
/// a wasm64 memory. Asyncify's descriptor layout is i32-only (wasm32);
/// mixing a wasm64 module in would silently corrupt the pointer
/// arithmetic in `asyncify_start_unwind` / `start_rewind`. The
/// transpile-level Asyncify gate rejects up front rather than emit
/// a driver that could under/overflow.
pub fn uses_wasm64(tree: &crate::component::ComponentTree) -> bool {
    use wasmparser::{Parser, Payload};
    for m in &tree.core_modules {
        for payload in Parser::new(0).parse_all(&m.bytes) {
            let Ok(payload) = payload else { continue };
            if let Payload::MemorySection(reader) = payload {
                for entry in reader {
                    let Ok(mem) = entry else { continue };
                    if mem.memory64 {
                        return true;
                    }
                }
            }
        }
    }
    false
}
