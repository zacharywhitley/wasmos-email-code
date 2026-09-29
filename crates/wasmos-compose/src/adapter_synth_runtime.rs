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

use anyhow::{anyhow, Context, Result};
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
