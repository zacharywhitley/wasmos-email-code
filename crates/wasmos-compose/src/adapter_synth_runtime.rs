//! Path B — runtime synthesis of adapter component blobs.
//!
//! When [`crate::adapter_blobs::find_blob_for_pair`] has no bundled
//! blob covering a `(using_import, used_import)` conflict tuple, this
//! module synthesizes one on the fly from the consumer's own type
//! information. The synthesized blob has the same shape as a bundled
//! blob (an outer world importing both interfaces and re-exporting
//! them with unified resource identity), and its core module uses the
//! same forwarding_module generator as the build-script path.
//!
//! # Approach
//!
//! 1. Decode the consumer's component bytes to a
//!    [`wit_parser::Resolve`] + `WorldId`.
//! 2. Locate the two [`wit_parser::InterfaceId`]s the conflict names
//!    by walking the consumer's world imports and matching on the
//!    interface's fully-qualified name.
//! 3. Register a fresh package + world in the same [`Resolve`] that
//!    imports both interfaces at the outer scope and exports them.
//!    The `use` refs inside the two interfaces resolve against the
//!    same outer scope, so `wit_component::ComponentEncoder` emits an
//!    `alias outer 1 …` chain wasmparser accepts.
//! 4. Emit a forwarding core module against the new world (see
//!    [`crate::forwarding::forwarding_module`]) and wrap it via
//!    [`wit_component::ComponentEncoder`] to produce blob bytes.
//!
//! # Limitations
//!
//! * Only the sync Legacy ABI is supported (matches path A).
//! * Interfaces with async imports fall back to `dummy_module` inside
//!   `forwarding_module`; those exports trap if actually invoked.
//! * If the consumer's component doesn't carry the WIT-level type
//!   information (e.g. a wasm module lifted-through), decoding fails
//!   and the conflict remains unserved. In practice every cargo-
//!   component-produced consumer carries the metadata.

use anyhow::{anyhow, bail, Context, Result};
use indexmap::IndexMap;
use wit_component::{ComponentEncoder, StringEncoding};
use wit_parser::{
    Docs, InterfaceId, LiftLowerAbi, ManglingAndAbi, PackageId, Resolve, Stability, World,
    WorldItem, WorldKey,
};

use crate::forwarding::forwarding_module;

/// Synthesize an adapter component blob for the given interface pair
/// against `consumer_bytes`.
///
/// Returns the component `.wasm` bytes ready to be registered as a
/// [`wac_types::Package`] in the composition graph.
pub fn synthesize_adapter_blob_for_pair(
    consumer_bytes: &[u8],
    using_import: &str,
    used_import: &str,
) -> Result<Vec<u8>> {
    let decoded = wit_parser::decoding::decode(consumer_bytes)
        .with_context(|| "decoding consumer component bytes for path B adapter synthesis")?;
    let (mut resolve, consumer_world) = match decoded {
        wit_parser::decoding::DecodedWasm::Component(r, w) => (r, w),
        wit_parser::decoding::DecodedWasm::WitPackage(_, _) => {
            return Err(anyhow!(
                "consumer is a WIT package, not a component — cannot synthesize adapter"
            ));
        }
    };

    let (using_iface, used_iface) =
        find_interface_pair(&resolve, consumer_world, using_import, used_import)?;

    // Create a fresh package to own the synthesized world. Its name
    // is scoped so it does not collide with any real package in the
    // graph — path A uses `adapter:<name>#N`, we use `adapter:runtime`
    // with the pair hash appended.
    let pkg_name = wit_parser::PackageName {
        namespace: "adapter".into(),
        name: format!("runtime-{}", short_pair_slug(using_import, used_import)),
        version: None,
    };
    let pkg_id: PackageId = resolve.packages.alloc(wit_parser::Package {
        name: pkg_name.clone(),
        docs: Docs::default(),
        interfaces: Default::default(),
        worlds: Default::default(),
    });

    // Register the world's imports and exports keyed by the interface's
    // fully-qualified name — matching the conflict tuple entries so
    // callers can wire against them by string identity.
    //
    // Order matters: `wit_component::encode_world` iterates the
    // import/export IndexMaps in insertion order and rejects a `use`
    // ref to an interface it hasn't yet encoded. Insert the USED
    // interface first (the dependency), then the USING interface (the
    // dependent).
    let mut imports: IndexMap<WorldKey, WorldItem> = IndexMap::new();
    let mut exports: IndexMap<WorldKey, WorldItem> = IndexMap::new();

    let import_stability = Stability::Unknown;

    imports.insert(
        WorldKey::Interface(used_iface),
        WorldItem::Interface {
            id: used_iface,
            stability: import_stability.clone(),
            span: Default::default(),
            docs: Docs::default(),
            external_id: None,
        },
    );
    imports.insert(
        WorldKey::Interface(using_iface),
        WorldItem::Interface {
            id: using_iface,
            stability: import_stability.clone(),
            span: Default::default(),
            docs: Docs::default(),
            external_id: None,
        },
    );
    exports.insert(
        WorldKey::Interface(used_iface),
        WorldItem::Interface {
            id: used_iface,
            stability: import_stability.clone(),
            span: Default::default(),
            docs: Docs::default(),
            external_id: None,
        },
    );
    exports.insert(
        WorldKey::Interface(using_iface),
        WorldItem::Interface {
            id: using_iface,
            stability: import_stability.clone(),
            span: Default::default(),
            docs: Docs::default(),
            external_id: None,
        },
    );

    let world = World {
        name: "adapter".into(),
        imports,
        exports,
        package: Some(pkg_id),
        docs: Docs::default(),
        stability: Stability::Unknown,
        includes: Vec::new(),
        span: Default::default(),
    };
    let world_id = resolve.worlds.alloc(world);

    // Link the world back into the package's world index.
    let pkg = &mut resolve.packages[pkg_id];
    pkg.worlds.insert("adapter".to_string(), world_id);

    // Also register the two interfaces on our new package by name so
    // WitPrinter and ComponentEncoder can walk them without name
    // collisions. We DON'T move ownership — we just reference the
    // existing InterfaceIds from within our package's index. wit-parser
    // permits an interface to appear in multiple packages' name maps
    // as long as its own `package` field stays consistent; ours doesn't
    // touch that.
    // (Skipped intentionally: ComponentEncoder walks WorldItem::Interface
    //  directly via `id`, and doesn't consult the outer package's
    //  interface index for the emitted world.)

    // Generate the forwarding core module + wrap into a component.
    let mut module = forwarding_module(
        &resolve,
        world_id,
        ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
    );
    wit_component::embed_component_metadata(
        &mut module,
        &resolve,
        world_id,
        StringEncoding::UTF8,
    )
    .context("embedding component metadata into synthesized adapter core module")?;

    let mut encoder = ComponentEncoder::default()
        .validate(true)
        .module(&module)
        .context("wrapping synthesized core module with ComponentEncoder")?;
    let bytes = encoder
        .encode()
        .context("encoding synthesized adapter component")?;
    Ok(bytes)
}

/// Locate the two `InterfaceId`s the conflict names by walking the
/// consumer's world imports.
fn find_interface_pair(
    resolve: &Resolve,
    consumer_world: wit_parser::WorldId,
    using_import: &str,
    used_import: &str,
) -> Result<(InterfaceId, InterfaceId)> {
    let world = &resolve.worlds[consumer_world];

    let mut using = None;
    let mut used = None;

    for (key, item) in world.imports.iter() {
        let iface_id = match item {
            WorldItem::Interface { id, .. } => *id,
            _ => continue,
        };
        let iface_name = world_key_display(resolve, key);
        if iface_name == using_import {
            using = Some(iface_id);
        }
        if iface_name == used_import {
            used = Some(iface_id);
        }
    }

    let using = using.ok_or_else(|| {
        anyhow!("using_import `{using_import}` not found among consumer world imports")
    })?;
    let used = used
        .ok_or_else(|| anyhow!("used_import `{used_import}` not found among consumer world imports"))?;

    if using == used {
        return Err(anyhow!(
            "using_import and used_import resolved to the same InterfaceId — no cross-import bridge needed"
        ));
    }

    Ok((using, used))
}

/// Format a [`WorldKey`] the same way conflict tuples spell it —
/// interface keys become `pkg:name/iface@ver`, name keys stay as-is.
fn world_key_display(resolve: &Resolve, key: &WorldKey) -> String {
    match key {
        WorldKey::Name(n) => n.clone(),
        WorldKey::Interface(id) => {
            let iface = &resolve.interfaces[*id];
            if let Some(pkg_id) = iface.package {
                let pkg = &resolve.packages[pkg_id];
                let iface_name = iface.name.as_deref().unwrap_or("");
                match &pkg.name.version {
                    Some(v) => format!(
                        "{}:{}/{}@{}",
                        pkg.name.namespace, pkg.name.name, iface_name, v
                    ),
                    None => format!("{}:{}/{}", pkg.name.namespace, pkg.name.name, iface_name),
                }
            } else {
                iface.name.clone().unwrap_or_default()
            }
        }
    }
}

/// A short slug used to make each synthesized adapter package's name
/// distinct — hashes the pair into 8 hex chars so identical pairs
/// share the slug and different pairs don't collide in typical usage.
fn short_pair_slug(using_import: &str, used_import: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    using_import.hash(&mut hasher);
    used_import.hash(&mut hasher);
    format!("{:08x}", (hasher.finish() as u32))
}

/// F2 remaining — cross-version adapter synthesis.
///
/// Given a consumer whose world imports the same interface at TWO
/// different versions (or one consumer at v1 and another at v2 with
/// matching bytes), synthesize a bridge component whose outer world:
///
/// * imports the interface at `v1_name` (the canonical version), and
/// * exports the same interface at `v2_name` via WIT `use v1.{...}`
///   aliases so resource identities are unified across the boundary.
///
/// Consumer wiring: v1-importing consumers stay wired to the wrapper's
/// outer import; v2-importing consumers get their instantiation arg
/// re-routed through the bridge's re-exported v2 instance. Both
/// consumers see the same resource identities.
///
/// **Requirements**:
/// * `consumer_bytes` must decode as a component and its world must
///   import `v1_name`.
/// * `v1_name` and `v2_name` must differ only in version (same
///   package namespace, package name, and interface name).
///
/// **Limitations** (2026-09-30):
/// * Free interface-level functions on v1 are re-declared in the v2
///   shim via `emit_wit_free_function`; resource methods still come
///   via the `use` alias. Interfaces with mixed resource + free-fn
///   shape bridge cleanly (verified in
///   `cross_version_synth_bridges_interface_with_free_functions`).
/// * Transitive `use` refs inside v1 propagate unchanged.
/// * **Fundamental gap (falsified 2026-09-30):** the emitted bridge
///   is a valid COMPONENT (its outer world encodes fine) but is NOT
///   yet usable as a v2 provider in a compose plan. `use v1.T` on
///   the v2 shim aliases a resource's TYPE identity but not its
///   METHOD interface at the aliased scope, so a downstream
///   v2-importing consumer's own `dummy_module + ComponentEncoder`
///   step fails with "import interface `v2` is missing function
///   `[method]resource.method`". Closing this requires a different
///   shim design — likely re-declaring resources + methods at v2's
///   scope AND proving type identity via a wasm-encoder-level alias
///   channel. See `docs/design/wasmos-compose-friction-ledger.md`
///   §F2 for the full write-up.
///
/// Returns the ~2-3 KB bridge component `.wasm` bytes.
pub fn synthesize_cross_version_adapter_blob(
    consumer_bytes: &[u8],
    v1_name: &str,
    v2_name: &str,
) -> Result<Vec<u8>> {
    let (v1_ns, v1_pkg, v1_iface, v1_ver) = parse_versioned_import(v1_name)
        .with_context(|| format!("parse v1_name `{v1_name}`"))?;
    let (v2_ns, v2_pkg, v2_iface, v2_ver) = parse_versioned_import(v2_name)
        .with_context(|| format!("parse v2_name `{v2_name}`"))?;
    if v1_ns != v2_ns || v1_pkg != v2_pkg || v1_iface != v2_iface {
        bail!(
            "cross-version synth requires same base name; got `{v1_name}` × `{v2_name}`"
        );
    }
    if v1_ver == v2_ver {
        bail!("cross-version synth requires DIFFERENT versions; got `{v1_ver}` on both sides");
    }

    // Decode the consumer to find v1's interface declaration.
    let decoded = wit_parser::decoding::decode(consumer_bytes)
        .with_context(|| "decoding consumer bytes for cross-version adapter synthesis")?;
    let (resolve, consumer_world) = match decoded {
        wit_parser::decoding::DecodedWasm::Component(r, w) => (r, w),
        wit_parser::decoding::DecodedWasm::WitPackage(_, _) => {
            return Err(anyhow!("consumer bytes decode as WIT package, not a component"));
        }
    };
    let world = &resolve.worlds[consumer_world];
    let mut v1_iface_id: Option<InterfaceId> = None;
    for (key, item) in world.imports.iter() {
        if let WorldItem::Interface { id, .. } = item {
            if world_key_display(&resolve, key) == v1_name {
                v1_iface_id = Some(*id);
                break;
            }
        }
    }
    let v1_iface_id = v1_iface_id
        .ok_or_else(|| anyhow!("v1 interface `{v1_name}` not found in consumer world imports"))?;

    // Collect the v1 interface's resource names — the v2 shim aliases
    // exactly these. Non-resource types (variants, records, etc.) also
    // need `use` re-exports; the current implementation aliases every
    // top-level type name to keep the shim structurally equivalent.
    let v1_iface = &resolve.interfaces[v1_iface_id];
    let mut aliased_type_names: Vec<String> = v1_iface.types.keys().cloned().collect();
    aliased_type_names.sort();
    if aliased_type_names.is_empty() {
        bail!(
            "cross-version synth: v1 interface `{v1_name}` declares no types to alias; \
             nothing to bridge"
        );
    }

    // Serialize the v1 package via WitPrinter so we can drop it into a
    // fresh Resolve verbatim. Uses `print_package` on v1's owning
    // package; nested packages are handled per-interface.
    let v1_pkg_id = v1_iface
        .package
        .ok_or_else(|| anyhow!("v1 interface has no owning package"))?;
    let mut printer = wit_component::WitPrinter::default();
    printer
        .print_package(&resolve, v1_pkg_id, true)
        .context("WitPrinter::print_package for v1")?;
    let v1_wit: String = printer.output.to_string();

    // Build the v2 shim: same package name at v2's version, with an
    // interface of the same name whose body has:
    //   1. `use v1/iface@v1.{types}` to alias every top-level type
    //      (resources come with their methods).
    //   2. Redeclared free (freestanding / async freestanding)
    //      functions from v1, using the aliased type names.
    let iface_name = v1_iface
        .name
        .clone()
        .ok_or_else(|| anyhow!("v1 interface has no name"))?;
    let use_list = aliased_type_names.join(", ");
    let mut free_fn_lines: Vec<String> = Vec::new();
    for (_, func) in v1_iface.functions.iter() {
        if let Some(line) = emit_wit_free_function(&resolve, func)? {
            free_fn_lines.push(line);
        }
    }
    let free_fn_block = if free_fn_lines.is_empty() {
        String::new()
    } else {
        format!("\n{}", free_fn_lines.join("\n"))
    };
    let v2_wit = format!(
        "package {v2_ns}:{v2_pkg}@{v2_ver};\n\
         interface {iface_name} {{\n\
         \x20   use {v1_ns}:{v1_pkg}/{iface_name}@{v1_ver}.{{ {use_list} }};{free_fn_block}\n\
         }}\n"
    );

    // Adapter world — imports v1, exports v2. Package name includes a
    // deterministic slug so multiple bridge adapters coexist.
    let adapter_pkg_name = format!(
        "xversion-{v1_ns}-{v1_pkg}-{iface_name}-{}",
        short_pair_slug(v1_name, v2_name),
    );
    let adapter_wit = format!(
        "package adapter:{adapter_pkg_name}@0.1.0;\n\
         world adapter {{\n\
         \x20   import {v1_ns}:{v1_pkg}/{iface_name}@{v1_ver};\n\
         \x20   export {v2_ns}:{v2_pkg}/{iface_name}@{v2_ver};\n\
         }}\n"
    );

    // Push into fresh Resolve.
    let mut r = wit_parser::Resolve::default();
    r.push_str("v1.wit", &v1_wit)
        .with_context(|| format!("push v1 WIT:\n{v1_wit}"))?;
    r.push_str("v2.wit", &v2_wit)
        .with_context(|| format!("push v2 shim WIT:\n{v2_wit}"))?;
    let adapter_pkg_id = r
        .push_str("adapter.wit", &adapter_wit)
        .with_context(|| format!("push adapter WIT:\n{adapter_wit}"))?;
    let adapter_world_id = r.packages[adapter_pkg_id]
        .worlds
        .values()
        .copied()
        .next()
        .ok_or_else(|| anyhow!("adapter package has no world"))?;

    // Emit via the same forwarding_module + ComponentEncoder pipeline
    // that Path B intra-consumer synthesis uses.
    let mut module = crate::forwarding::forwarding_module(
        &r,
        adapter_world_id,
        ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
    );
    wit_component::embed_component_metadata(
        &mut module,
        &r,
        adapter_world_id,
        StringEncoding::UTF8,
    )
    .context("embedding component metadata into cross-version adapter core module")?;
    let mut encoder = ComponentEncoder::default()
        .validate(true)
        .module(&module)
        .context("wrapping cross-version adapter core module with ComponentEncoder")?;
    let bytes = encoder
        .encode()
        .context("encoding cross-version adapter component")?;
    Ok(bytes)
}

/// Emit a WIT type reference for `ty`, resolving named types by
/// their short name (v2 shim aliases will match them). Handles the
/// core primitive + container shapes wasi:io/streams-family
/// interfaces produce. Unsupported shapes bail — caller falls back
/// to the rustdoc-documented limitation ("interfaces with free
/// functions using shape X need extended shim template").
fn emit_wit_type_ref(resolve: &wit_parser::Resolve, ty: &wit_parser::Type) -> Result<String> {
    use wit_parser::{Handle, Type, TypeDefKind};
    Ok(match ty {
        Type::Bool => "bool".into(),
        Type::U8 => "u8".into(),
        Type::U16 => "u16".into(),
        Type::U32 => "u32".into(),
        Type::U64 => "u64".into(),
        Type::S8 => "s8".into(),
        Type::S16 => "s16".into(),
        Type::S32 => "s32".into(),
        Type::S64 => "s64".into(),
        Type::F32 => "f32".into(),
        Type::F64 => "f64".into(),
        Type::Char => "char".into(),
        Type::String => "string".into(),
        Type::ErrorContext => "error-context".into(),
        Type::Id(id) => {
            let td = &resolve.types[*id];
            match &td.kind {
                TypeDefKind::Handle(Handle::Own(inner)) => {
                    let name = resolve.types[*inner]
                        .name
                        .clone()
                        .ok_or_else(|| anyhow!("own<T> targets unnamed type"))?;
                    name
                }
                TypeDefKind::Handle(Handle::Borrow(inner)) => {
                    let name = resolve.types[*inner]
                        .name
                        .clone()
                        .ok_or_else(|| anyhow!("borrow<T> targets unnamed type"))?;
                    format!("borrow<{name}>")
                }
                TypeDefKind::List(inner) => {
                    format!("list<{}>", emit_wit_type_ref(resolve, inner)?)
                }
                TypeDefKind::Option(inner) => {
                    format!("option<{}>", emit_wit_type_ref(resolve, inner)?)
                }
                TypeDefKind::Result(r) => {
                    let ok_s = match &r.ok {
                        Some(t) => emit_wit_type_ref(resolve, t)?,
                        None => "_".into(),
                    };
                    let err_s = match &r.err {
                        Some(t) => emit_wit_type_ref(resolve, t)?,
                        None => "_".into(),
                    };
                    format!("result<{ok_s}, {err_s}>")
                }
                TypeDefKind::Tuple(t) => {
                    let items: Result<Vec<String>> =
                        t.types.iter().map(|ty| emit_wit_type_ref(resolve, ty)).collect();
                    format!("tuple<{}>", items?.join(", "))
                }
                TypeDefKind::Type(inner) => emit_wit_type_ref(resolve, inner)?,
                // Container shapes added 2026-09-30.
                TypeDefKind::Map(k, v) => {
                    format!(
                        "map<{}, {}>",
                        emit_wit_type_ref(resolve, k)?,
                        emit_wit_type_ref(resolve, v)?,
                    )
                }
                TypeDefKind::FixedLengthList(inner, n) => {
                    format!(
                        "list<{}, {n}>",
                        emit_wit_type_ref(resolve, inner)?,
                    )
                }
                TypeDefKind::Future(inner) => match inner {
                    Some(t) => format!("future<{}>", emit_wit_type_ref(resolve, t)?),
                    None => "future".into(),
                },
                TypeDefKind::Stream(inner) => match inner {
                    Some(t) => format!("stream<{}>", emit_wit_type_ref(resolve, t)?),
                    None => "stream".into(),
                },
                _ => td
                    .name
                    .clone()
                    .ok_or_else(|| anyhow!("unnamed non-container type in v1"))?,
            }
        }
    })
}

/// Emit a WIT function signature line matching v1's `func` — for use
/// in the v2 shim body. Skips resource-scoped methods (they come with
/// the resource's `use` alias); handles freestanding + async
/// freestanding kinds. Returns `Ok(None)` for kinds the current shim
/// template doesn't support.
fn emit_wit_free_function(
    resolve: &wit_parser::Resolve,
    func: &wit_parser::Function,
) -> Result<Option<String>> {
    use wit_parser::FunctionKind;
    let async_prefix = match &func.kind {
        FunctionKind::Freestanding => "",
        FunctionKind::AsyncFreestanding => "async ",
        // Methods / constructors / statics come with the resource
        // declaration via `use`; skip them here.
        _ => return Ok(None),
    };
    let params: Result<Vec<String>> = func
        .params
        .iter()
        .map(|p| {
            let ty = emit_wit_type_ref(resolve, &p.ty)?;
            Ok(format!("{}: {}", p.name, ty))
        })
        .collect();
    let params_str = params?.join(", ");
    let result_str = match &func.result {
        Some(ty) => format!(" -> {}", emit_wit_type_ref(resolve, ty)?),
        None => String::new(),
    };
    Ok(Some(format!(
        "    {}: {async_prefix}func({params_str}){result_str};",
        func.name,
    )))
}

/// Public feasibility check — given a `(v1_name, v2_name)` pair,
/// return whether `synthesize_cross_version_adapter_blob` will
/// accept the pair based on its parseable-name preconditions.
/// Callers use this to decide between Path A (bundled) and Path B
/// (runtime cross-version synth) BEFORE decoding consumer bytes.
///
/// The check is purely name-based; it does NOT verify that the two
/// versions are structurally equivalent or that a specific consumer
/// declares one of them. For those deeper checks, call the synth
/// function directly and inspect the `Result`.
///
/// Returns:
/// * `Ok(())` — pair passes name-only preconditions (same
///   namespace + package + interface, different version).
/// * `Err(reason)` — human-readable reason the pair can't be
///   bridged by name-based synth.
pub fn can_synthesize_bridge_between(v1_name: &str, v2_name: &str) -> Result<()> {
    let (v1_ns, v1_pkg, v1_iface, v1_ver) = parse_versioned_import(v1_name)?;
    let (v2_ns, v2_pkg, v2_iface, v2_ver) = parse_versioned_import(v2_name)?;
    if v1_ns != v2_ns || v1_pkg != v2_pkg || v1_iface != v2_iface {
        bail!(
            "cross-version bridge requires same base name; got `{v1_name}` × `{v2_name}`"
        );
    }
    if v1_ver == v2_ver {
        bail!(
            "cross-version bridge requires DIFFERENT versions; got `{v1_ver}` on both sides"
        );
    }
    Ok(())
}

/// Parse a versioned interface import name such as
/// `wasi:io/streams@0.2.6` into `(namespace, package, interface, version)`.
fn parse_versioned_import(name: &str) -> Result<(String, String, String, String)> {
    // Split at '@' → (base, version)
    let (base, ver) = name.split_once('@').ok_or_else(|| {
        anyhow!("import `{name}` has no @version suffix; can't participate in cross-version synth")
    })?;
    // Split base at '/' → (pkg_id, iface)
    let (pkg_id, iface) = base
        .split_once('/')
        .ok_or_else(|| anyhow!("import `{name}` missing /iface segment"))?;
    // Split pkg_id at ':' → (namespace, package)
    let (ns, pkg) = pkg_id
        .split_once(':')
        .ok_or_else(|| anyhow!("import `{name}` package `{pkg_id}` missing :namespace prefix"))?;
    Ok((ns.into(), pkg.into(), iface.into(), ver.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Confirms the pair-slug is deterministic across calls with the
    /// same inputs — otherwise multiple `synthesize_adapters` passes
    /// would register the same conflict under different package
    /// names and duplicate work.
    #[test]
    fn pair_slug_is_deterministic() {
        let a = short_pair_slug("wasi:cli/stdin@0.2.3", "wasi:io/streams@0.2.3");
        let b = short_pair_slug("wasi:cli/stdin@0.2.3", "wasi:io/streams@0.2.3");
        assert_eq!(a, b);

        let c = short_pair_slug("wasi:cli/stdout@0.2.3", "wasi:io/streams@0.2.3");
        assert_ne!(a, c, "different pairs should produce different slugs");
    }

    /// F2 remaining — runtime cross-version synthesis. Build a
    /// consumer that imports a resource-only interface at v1, then
    /// call `synthesize_cross_version_adapter_blob` to bridge to v2.
    /// Assert the emitted bytes wasmparser-validate cleanly.
    #[test]
    fn cross_version_synth_bridges_resource_only_interface() {
        use wit_component::{ComponentEncoder, StringEncoding};
        use wit_parser::Resolve;
        // v1 = test:io-xv@0.2.6, v2 = test:io-xv@0.2.8. Resource-only
        // interface (no free functions) — matches wasi:io/streams
        // shape (resources with methods + no free interface fns).
        let wit_v1 = r#"
package test:io-xv@0.2.6;
interface streams {
    resource input-stream {
        read: func(len: u64) -> list<u8>;
    }
}
"#;
        let wit_consumer = r#"
package test:consumer-xv@0.1.0;
world c {
    import test:io-xv/streams@0.2.6;
}
"#;
        let mut resolve = Resolve::default();
        resolve.push_str("io.wit", wit_v1).expect("push v1");
        let pkg = resolve
            .push_str("consumer.wit", wit_consumer)
            .expect("push consumer");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .next()
            .expect("consumer has one world");
        let mut module = wit_component::dummy_module(
            &resolve,
            world_id,
            ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
        );
        wit_component::embed_component_metadata(
            &mut module,
            &resolve,
            world_id,
            StringEncoding::UTF8,
        )
        .expect("embed metadata");
        let consumer_bytes = ComponentEncoder::default()
            .validate(true)
            .module(&module)
            .expect("encoder.module")
            .encode()
            .expect("encoder.encode");

        // Synthesize the cross-version bridge.
        let bridge = synthesize_cross_version_adapter_blob(
            &consumer_bytes,
            "test:io-xv/streams@0.2.6",
            "test:io-xv/streams@0.2.8",
        )
        .expect("cross-version synth should succeed");
        assert!(!bridge.is_empty(), "bridge component should not be empty");
        wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(&bridge)
            .expect("bridge wasmparser-validate");

        // Sanity: decode the emitted bridge and confirm it declares
        // both the v1 import and the v2 export.
        let decoded_bridge = wit_parser::decoding::decode(&bridge)
            .expect("decode bridge component");
        let (r2, w2) = match decoded_bridge {
            wit_parser::decoding::DecodedWasm::Component(r, w) => (r, w),
            _ => panic!("bridge decoded as WIT package, not component"),
        };
        let bridge_world = &r2.worlds[w2];
        let import_names: Vec<String> = bridge_world
            .imports
            .keys()
            .map(|k| r2.name_world_key(k))
            .collect();
        let export_names: Vec<String> = bridge_world
            .exports
            .keys()
            .map(|k| r2.name_world_key(k))
            .collect();
        assert!(
            import_names.iter().any(|n| n == "test:io-xv/streams@0.2.6"),
            "bridge missing v1 import; imports were: {import_names:?}",
        );
        assert!(
            export_names.iter().any(|n| n == "test:io-xv/streams@0.2.8"),
            "bridge missing v2 export; exports were: {export_names:?}",
        );
    }

    #[test]
    fn can_synthesize_bridge_between_accepts_valid_pair() {
        can_synthesize_bridge_between(
            "wasi:io/streams@0.2.6",
            "wasi:io/streams@0.2.8",
        )
        .expect("valid version-skew pair should be accepted");
    }

    #[test]
    fn can_synthesize_bridge_between_rejects_same_version() {
        let err = can_synthesize_bridge_between(
            "wasi:io/streams@0.2.6",
            "wasi:io/streams@0.2.6",
        )
        .err()
        .expect("same version should reject");
        assert!(format!("{err:?}").contains("DIFFERENT versions"));
    }

    #[test]
    fn can_synthesize_bridge_between_rejects_different_base() {
        let err = can_synthesize_bridge_between(
            "wasi:io/streams@0.2.6",
            "wasi:cli/stdin@0.2.6",
        )
        .err()
        .expect("mismatched base should reject");
        assert!(format!("{err:?}").contains("same base name"));
    }

    #[test]
    fn can_synthesize_bridge_between_rejects_missing_version() {
        let err = can_synthesize_bridge_between(
            "wasi:io/streams",
            "wasi:io/streams@0.2.8",
        )
        .err()
        .expect("unversioned name should reject");
        assert!(format!("{err:?}").contains("has no @version suffix"));
    }

    #[test]
    fn cross_version_synth_rejects_same_version() {
        let dummy_bytes = wat::parse_str("(component)").expect("valid component wat");
        let result = synthesize_cross_version_adapter_blob(
            &dummy_bytes,
            "wasi:io/streams@0.2.6",
            "wasi:io/streams@0.2.6",
        );
        let err = result.err().expect("same version should reject");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("DIFFERENT versions"),
            "expected same-version rejection marker, got: {msg}",
        );
    }

    /// F2 shim template — bridges an interface with a free function
    /// (`get-stream: func() -> input-stream`) in addition to a
    /// resource. This is the failure mode the earlier synth couldn't
    /// handle before the emit_wit_free_function helper landed.
    #[test]
    fn cross_version_synth_bridges_interface_with_free_functions() {
        use wit_component::{ComponentEncoder, StringEncoding};
        use wit_parser::Resolve;
        let wit_v1 = r#"
package test:io-freefn@0.2.6;
interface streams {
    resource input-stream {
        read: func(len: u64) -> list<u8>;
    }
    get-stream: func() -> input-stream;
    read-all: func(s: borrow<input-stream>, limit: u64) -> list<u8>;
}
"#;
        let wit_consumer = r#"
package test:consumer-freefn@0.1.0;
world c {
    import test:io-freefn/streams@0.2.6;
}
"#;
        let mut resolve = Resolve::default();
        resolve.push_str("io.wit", wit_v1).expect("push v1");
        let pkg = resolve
            .push_str("consumer.wit", wit_consumer)
            .expect("push consumer");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .next()
            .expect("consumer has one world");
        let mut module = wit_component::dummy_module(
            &resolve,
            world_id,
            ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
        );
        wit_component::embed_component_metadata(
            &mut module,
            &resolve,
            world_id,
            StringEncoding::UTF8,
        )
        .expect("embed metadata");
        let consumer_bytes = ComponentEncoder::default()
            .validate(true)
            .module(&module)
            .expect("encoder.module")
            .encode()
            .expect("encoder.encode");

        let bridge = synthesize_cross_version_adapter_blob(
            &consumer_bytes,
            "test:io-freefn/streams@0.2.6",
            "test:io-freefn/streams@0.2.8",
        )
        .expect("free-function bridge should succeed");
        assert!(!bridge.is_empty());
        wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(&bridge)
            .expect("bridge with free functions should wasmparser-validate");
    }

    #[test]
    fn cross_version_synth_rejects_different_base() {
        let dummy_bytes = wat::parse_str("(component)").expect("valid component wat");
        let result = synthesize_cross_version_adapter_blob(
            &dummy_bytes,
            "wasi:io/streams@0.2.6",
            "wasi:cli/stdin@0.2.8",
        );
        let err = result.err().expect("mismatched base should reject");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("same base name"),
            "expected same-base rejection marker, got: {msg}",
        );
    }

    /// F1 fix arc Slice 5 — Path B runtime synth must handle
    /// arbitrary WASI-style versioned pairs, not just the 0.2.3 the
    /// bundled roster covers. The `version: None` on the emitted
    /// adapter package + version-from-source pass-through together
    /// give version-independence; this test locks that behaviour by
    /// exercising a synthesized pair at a version deliberately
    /// distant from anything bundled.
    ///
    /// Approach: build a minimal consumer with two imports where one
    /// interface uses the other's resource type, at an unusual
    /// (`test:*@0.9.9`) version pair, then run
    /// `synthesize_adapter_blob_for_pair` and confirm the resulting
    /// bytes wasmparser-validate cleanly.
    #[test]
    fn runtime_synth_produces_valid_adapter_for_arbitrary_version() {
        use wit_component::{ComponentEncoder, StringEncoding};
        use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

        let streams_wit = r#"
package test:io-slice5@0.9.9;
interface streams {
    resource input-stream {
        read: func(len: u64) -> list<u8>;
    }
}
"#;
        let stdin_wit = r#"
package test:cli-slice5@0.9.9;
interface stdin {
    use test:io-slice5/streams@0.9.9.{input-stream};
    get-stdin: func() -> input-stream;
}
"#;
        let consumer_wit = r#"
package test:consumer-slice5@0.1.0;
world c {
    import test:io-slice5/streams@0.9.9;
    import test:cli-slice5/stdin@0.9.9;
}
"#;
        let mut resolve = Resolve::default();
        resolve.push_str("io.wit", streams_wit).expect("push io");
        resolve.push_str("cli.wit", stdin_wit).expect("push cli");
        let consumer_pkg = resolve
            .push_str("consumer.wit", consumer_wit)
            .expect("push consumer");
        let world_id = resolve.packages[consumer_pkg]
            .worlds
            .values()
            .copied()
            .next()
            .expect("consumer package has one world");
        let mut module = wit_component::dummy_module(
            &resolve,
            world_id,
            ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
        );
        wit_component::embed_component_metadata(
            &mut module,
            &resolve,
            world_id,
            StringEncoding::UTF8,
        )
        .expect("embed metadata");
        let consumer_bytes = ComponentEncoder::default()
            .validate(true)
            .module(&module)
            .expect("encoder.module")
            .encode()
            .expect("encoder.encode");

        let blob_bytes = synthesize_adapter_blob_for_pair(
            &consumer_bytes,
            "test:cli-slice5/stdin@0.9.9",
            "test:io-slice5/streams@0.9.9",
        )
        .expect("Path B synth should succeed at arbitrary versions");

        // The synthesized blob must be a valid component. wasmparser
        // validation catches any encoder-level shape bugs the version-
        // parametrization could introduce.
        wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(&blob_bytes)
            .expect("synthesized adapter blob should wasmparser-validate at test:*@0.9.9");
    }
}
