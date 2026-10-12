//! WIT → JavaScript / TypeScript bindings generator.
//!
//! Library entry point. The [`generate`] function takes a resolved WIT
//! world and returns the JS and TS source text; the CLI is a thin
//! wrapper around it.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use wit_parser::decoding::{decode, DecodedWasm};
use wit_parser::{Resolve, WorldId};

pub mod component;
pub mod emit;
pub mod marshal;
pub mod names;

pub use component::{walk as walk_component, ComponentTree, WalkError};
pub use emit::typed_client::{generate as generate_typed_client, GeneratedClient};
pub use emit::{AsyncAbi, AsyncFallback, AsyncImports, EmitOptions, Role};

// PR3.5c (Option E Phase B) — public library surface for the
// `prepare-asyncify` CLI subcommand and any downstream caller that
// wants to run the Consumer/Implementer `wasm-opt --asyncify`
// preparation pass programmatically. `transform_bytes` is always
// available (bails at runtime without the feature); the higher-level
// walker helper is gated on `feature = "asyncify"`.
pub use emit::asyncify::{prepare_component_asyncify, transform_bytes};
pub use emit::transpile::onlylist_from_wiring_public as derive_asyncify_allowlist;

// PR 2 (Option E Phase B) test-only escape hatch — reverse-look up
// one core-side wasm `(imp_mod, imp_field)` at a specific
// core-instance and return the WIT-space `(namespace, function_name)`
// pair the import ultimately targets (or `None` for canon intrinsics /
// peer aliases / internal composed boundaries). `#[doc(hidden)]` on
// the definition — not part of the semver surface.
#[doc(hidden)]
pub use emit::transpile::wiring_reverse_lookup_for_test;

// Walk-correctness #3 Step 10 test-only escape hatch — derive the
// Asyncify `--pass-arg=asyncify-imports@…` allow-list from a raw
// component + `--async-imports` spec set, without running wasm-opt.
// `#[doc(hidden)]` on the definition — not part of the semver surface.
#[doc(hidden)]
pub use emit::transpile::asyncify_allowlist_for_test;

// Phase C — C2 canonical-option reader test-only escape hatch. Returns
// a stable, sorted debug dump of every canon-section entry across all
// scopes so `tests/canon_options.rs` can assert on
// `CanonFunctionWiring` / `CanonOptions` / `AsyncIntrinsicKind` shape
// without exposing the underlying internal types.
// `#[doc(hidden)]` on the definition — not part of the semver surface.
#[doc(hidden)]
pub use emit::transpile::canon_functions_debug_for_test;

pub struct Generated {
    pub world_name: String,
    pub js: String,
    pub ts: String,
    pub role: Role,
}

/// Load a `.wit` file, a WIT package directory, or a `.wasm` component
/// (or a WIT-package-encoded-as-wasm). Returns the resolved WIT plus
/// the candidate worlds to pick from.
///
/// Detection is by file extension for `.wasm`; anything else is treated
/// as WIT text (file) or a package (directory).
pub fn load_wit(path: &Path) -> Result<(Resolve, Vec<WorldId>)> {
    if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("wasm") {
        return load_wasm(path);
    }

    let mut resolve = Resolve::default();
    let pkg = if path.is_dir() {
        let (pkg, _sources) = resolve
            .push_dir(path)
            .with_context(|| format!("failed to load WIT package directory: {}", path.display()))?;
        pkg
    } else {
        let contents = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read WIT file: {}", path.display()))?;
        resolve
            .push_str(path, &contents)
            .with_context(|| format!("failed to parse WIT file: {}", path.display()))?
    };
    let worlds = resolve.packages[pkg].worlds.values().copied().collect();
    Ok((resolve, worlds))
}

fn load_wasm(path: &Path) -> Result<(Resolve, Vec<WorldId>)> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read wasm file: {}", path.display()))?;
    match decode(&bytes)
        .with_context(|| format!("failed to decode wasm component: {}", path.display()))?
    {
        DecodedWasm::Component(resolve, world) => Ok((resolve, vec![world])),
        DecodedWasm::WitPackage(resolve, pkg) => {
            let worlds = resolve.packages[pkg].worlds.values().copied().collect();
            Ok((resolve, worlds))
        }
    }
}

pub fn select_world(
    resolve: &Resolve,
    candidates: &[WorldId],
    name: Option<&str>,
) -> Result<WorldId> {
    match name {
        Some(name) => candidates
            .iter()
            .copied()
            .find(|w| resolve.worlds[*w].name == name)
            .ok_or_else(|| {
                let available: Vec<_> = candidates
                    .iter()
                    .map(|w| resolve.worlds[*w].name.as_str())
                    .collect();
                anyhow!(
                    "world `{name}` not found. available: [{}]",
                    available.join(", ")
                )
            }),
        None => match candidates.len() {
            1 => Ok(candidates[0]),
            0 => Err(anyhow!("no worlds found in WIT package")),
            _ => {
                let available: Vec<_> = candidates
                    .iter()
                    .map(|w| resolve.worlds[*w].name.as_str())
                    .collect();
                Err(anyhow!(
                    "multiple worlds; pass --world <name>. available: [{}]",
                    available.join(", ")
                ))
            }
        },
    }
}

/// Emit the default consumer-role bindings for a world. Kept as a
/// backward-compatible entry point; new callers should prefer
/// [`generate_with`].
pub fn generate(resolve: &Resolve, world: WorldId) -> Result<Generated> {
    generate_with(resolve, world, Role::Consumer)
}

/// Emit bindings for a world in the requested role.
///
/// - `Role::Consumer` — JS *calls* a wasm module that exports the WIT.
/// - `Role::Implementer` — JS *satisfies* a WIT that some wasm module
///   imports.
pub fn generate_with(resolve: &Resolve, world: WorldId, role: Role) -> Result<Generated> {
    generate_with_options(resolve, world, role, EmitOptions::default())
}

/// Same as [`generate_with`], plus emission-time knobs like the
/// `--async-imports` JSPI wrap set. Callers that don't need those
/// options should stick to [`generate_with`].
pub fn generate_with_options(
    resolve: &Resolve,
    world: WorldId,
    role: Role,
    options: EmitOptions,
) -> Result<Generated> {
    let world_name = resolve.worlds[world].name.clone();
    let (js, ts) = match role {
        Role::Consumer | Role::Implementer => {
            let js = emit::js::emit_with_options(resolve, world, role, options.clone())?;
            // Task #16 (Phase B export auto-wrap): the sidecar's
            // Promise<T> promise-wrap decision reads the same
            // classifier the JS emit uses (`should_auto_wrap_exports`),
            // so pass the same options through here.
            let ts = emit::ts::emit_with_options(resolve, world, role, options)?;
            (js, ts)
        }
        Role::RuntimeGuest => emit::runtime_guest::generate(resolve, world)?,
        Role::CPythonExt => emit::cpython_ext::generate(resolve, world)?,
    };
    Ok(Generated {
        world_name,
        js,
        ts,
        role,
    })
}

/// Emit a self-contained JS module for a composed component
/// (Option E Phase 2c).
///
/// Unlike [`generate_with_options`], this consumes the composed
/// component's raw bytes directly and produces a `.mjs` that
/// base64-embeds every core module, chains their
/// `WebAssembly.instantiate` calls with the correct cross-module
/// wiring, and exposes the top-level component exports as JS async
/// functions.
///
/// The `component_bytes` argument is the same input
/// [`walk_component`] accepts.
///
/// # Errors
///
/// - Component bytes fail to decode as a WIT-typed component.
/// - The transpile emitter hits a shape not yet supported
///   (exported resources, etc. — see
///   `emit::transpile::reject_unsupported_for_transpile`).
pub fn transpile_component(component_bytes: &[u8]) -> Result<String> {
    transpile_component_with_options(component_bytes, EmitOptions::default())
}

/// Same as [`transpile_component`] plus emission-time knobs. The load-
/// bearing knob for Phase 2k is `EmitOptions::async_imports`, which
/// wraps matched imports in `WebAssembly.Suspending` so a Promise-
/// returning JS impl suspends the calling wasm frame (JSPI) instead
/// of getting mis-lowered as an opaque object.
///
/// See `docs/wasmcm-interpreter-replacement-option-e-phase2k.md`
/// (cognition side) for the wiring narrative and the canonical
/// consumer shape (`tests/jspi/run.mjs`) for how to invoke a
/// promising-wrapped export.
pub fn transpile_component_with_options(
    component_bytes: &[u8],
    options: EmitOptions,
) -> Result<String> {
    use wit_parser::decoding::{decode, DecodedWasm};
    let decoded = decode(component_bytes).context("failed to decode wasm component (transpile)")?;
    let (resolve, world) = match decoded {
        DecodedWasm::Component(resolve, world) => (resolve, world),
        DecodedWasm::WitPackage(_, _) => {
            return Err(anyhow!(
                "transpile: input is a WIT package encoded as wasm, not a component"
            ));
        }
    };
    emit::transpile::emit_with_options(&resolve, world, component_bytes, options)
}
