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
