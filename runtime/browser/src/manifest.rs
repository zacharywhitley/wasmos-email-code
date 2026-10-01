//! Path B 3.9 Option 1 (2026-09-27) — parse the JS-side
//! `ComponentIntrospection` object returned by
//! `driver.introspect(instance_handle)` into a Rust struct.
//!
//! Uses `js_sys::Reflect` for field access — no serde-wasm-
//! bindgen dep pulled in. The JS shape is fixed (documented at
//! `wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-
//! guest-loader.d.mts`); Reflect is the lightest touch.
//!
//! Slice 3.9 Option 1 first pass covers the field access — the
//! `signature: string` is a printable WIT signature string, so
//! typed lift/lower against per-export signatures needs an
//! additional WIT-syntax parser (deferred to the follow-on that
//! wires wasmcm-canonical into call_export).

#![cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use js_sys::{Array, JsString, Object, Reflect};
use wasm_bindgen::{JsCast, JsValue};

extern crate alloc;

/// A single top-level import or export entry — direct
/// Rust mirror of the JS `ComponentExternEntry` interface.
/// `resources` is dropped in this pass; the wire-typed follow-
/// on picks it up when the resource-passing tests need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternEntry {
    /// The WIT-canonical name (e.g. `"wasi:cli/environment@0.2.0"`).
    pub name: String,
    /// One of `"instance"`, `"func"`, `"type"`, `"component"`,
    /// `"core-module"`, `"value"`, `"unknown"`. String-typed
    /// because the enum grows across CM point releases.
    pub kind: String,
    /// Printable WIT signature string (e.g. `"func() -> u32"`).
    /// Typed parsing lands in a follow-on.
    pub signature: String,
}

/// The parsed manifest — direct Rust mirror of the JS
/// `ComponentIntrospection` interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentManifest {
    /// The world identifier (e.g. `"my-world"`).
    pub world: String,
    /// The WIT package identifier (e.g. `"my:pkg@1.0.0"`).
    pub package: String,
    /// Top-level imports in the component's interface.
    pub imports: Vec<ExternEntry>,
    /// Top-level exports in the component's interface.
    pub exports: Vec<ExternEntry>,
}

impl ComponentManifest {
    /// The WIT-canonical import names filtered to `kind == "instance"`.
    /// This is the set that fills `CompiledComponent::imported_instance_names`.
    #[must_use]
    pub fn imported_instance_names(&self) -> Vec<String> {
        self.imports
            .iter()
            .filter(|e| e.kind == "instance")
            .map(|e| e.name.clone())
            .collect()
    }

    /// Look up an export by name. Returns None if the manifest
    /// has no export with that name.
    #[must_use]
    pub fn export(&self, name: &str) -> Option<&ExternEntry> {
        self.exports.iter().find(|e| e.name == name)
    }
}

/// Parse a JS `ComponentIntrospection` object (from
/// `driver.introspect(instance_handle)`) into a Rust
/// `ComponentManifest`. Errors on any missing / wrong-type
/// field.
pub fn parse_introspection(value: &JsValue) -> Result<ComponentManifest, String> {
    let obj: &Object = value
        .dyn_ref::<Object>()
        .ok_or_else(|| "introspection: not a JS Object".to_string())?;
    let world = read_string(obj, "world")?;
    let package = read_string(obj, "package")?;
    let imports = read_extern_array(obj, "imports")?;
    let exports = read_extern_array(obj, "exports")?;
    Ok(ComponentManifest {
        world,
        package,
        imports,
        exports,
    })
}

fn read_string(obj: &Object, key: &str) -> Result<String, String> {
    let v = Reflect::get(obj, &JsValue::from_str(key))
        .map_err(|e| format!("introspection: Reflect.get('{key}'): {e:?}"))?;
    v.dyn_ref::<JsString>()
        .map(|s| String::from(s))
        .ok_or_else(|| format!("introspection: '{key}' is not a string"))
}

fn read_extern_array(obj: &Object, key: &str) -> Result<Vec<ExternEntry>, String> {
    let v = Reflect::get(obj, &JsValue::from_str(key))
        .map_err(|e| format!("introspection: Reflect.get('{key}'): {e:?}"))?;
    let arr: &Array = v
        .dyn_ref::<Array>()
        .ok_or_else(|| format!("introspection: '{key}' is not an array"))?;
    let mut out = Vec::with_capacity(arr.length() as usize);
    for i in 0..arr.length() {
        let entry_val = arr.get(i);
        let entry_obj: &Object = entry_val
            .dyn_ref::<Object>()
            .ok_or_else(|| format!("introspection: '{key}'[{i}] is not an object"))?;
        out.push(ExternEntry {
            name: read_string(entry_obj, "name")?,
            kind: read_string(entry_obj, "kind")?,
            signature: read_string(entry_obj, "signature")?,
        });
    }
    Ok(out)
}
