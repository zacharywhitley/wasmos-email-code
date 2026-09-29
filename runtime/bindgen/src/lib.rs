//! Wasmos-native codegen from WIT to Rust code coupled to
//! `wasmos-runtime-api`.
//!
//! Slice 1 of the wasmos-bindgen arc (see
//! `docs/design/runtime-abstraction/wasmos-bindgen-arc.md`).
//! Implements the value-marshaling emitter: given a resolved WIT
//! world, emit Rust type definitions (structs for records,
//! enums for variants + enums + flags) plus
//! `TryFrom<Value>` / `From<T> for Value` roundtrip impls.
//!
//! Slice 2 grows host-import interface emission on top of this.
//! Slice 3 grows guest-export accessors. Slice 4 grows resource
//! handles. This file is the type-shape foundation everything
//! else builds on.
//!
//! ## Not shipping a macro yet
//!
//! Slice 1 is a **library-only** emitter: consumers construct a
//! `Bindgen` with a resolved `wit_parser::Resolve` + world name,
//! call `generate()`, and get back a `String` of Rust source.
//! Slices 2+3 land the `wasmos_runtime_bindgen::bindgen!`
//! proc-macro that wraps the library.
//!
//! ## Coverage
//!
//! **Handles** (Slice 1):
//! - Primitives: bool, {s,u}{8,16,32,64}, f32, f64, char, string
//! - Records → Rust structs with matching fields
//! - Variants → Rust enums with matching variants + optional payload
//! - Enums → Rust enums with unit variants only
//! - Flags → Rust newtype wrapping a bitset (u32 today)
//! - Type aliases → Rust `type` aliases
//! - Composition: `option<T>`, `list<T>`, `result<T, E>`,
//!   `tuple<T, U, ...>` mapped to the obvious Rust equivalents.
//!
//! **Deferred**:
//! - `resource X` (Slice 4)
//! - `stream<T>`, `future<T>`, error-context (workload-triggered)
//! - Owned/borrowed distinction (Slice 4 with resources)

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Context, Result, anyhow};
use wit_parser::{
    Enum, Field, Flags, Resolve, Type, TypeDefKind, TypeId, Variant, WorldId,
};

/// Which kind of resource-associated function the emitter is
/// producing dispatch for. See
/// [`Bindgen::emit_resource_method`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResourceMethodKind {
    /// Instance method — `[method]link.write(bytes)`. Consumer
    /// passes the resource handle explicitly.
    Method,
    /// Static method — `[static]link.make()`. No self handle.
    Static,
    /// Constructor — `link.constructor(seed)`. Returns a new
    /// `Resource<Self>`.
    Constructor,
}

/// Slice 3d (2026-09-28) — computed shape metadata for a single
/// function on the imports side. See
/// [`Bindgen::resolve_import_func_shape`].
struct ImportFuncShape<'f> {
    /// Rust ident for the trait method (freestanding: bare name;
    /// resource: `<resource>_<method>`, or `<resource>_new` for a
    /// constructor).
    rust_method_name: String,
    /// Wire-level method name — the string the dispatcher's
    /// `match method` arm compares against. Freestanding: bare;
    /// resource: `[method]<res>.<method>` / `[static]…` /
    /// `[constructor]<res>`.
    wire_name: String,
    /// Pascal-cased resource name (Some for method / static /
    /// constructor; None for freestanding). Used for the
    /// `Resource<T>` first-arg on methods.
    resource_pascal: Option<String>,
    /// True for `[method]` — signals the dispatcher to prepend a
    /// `handle: Resource<T>` decoded from the first Value.
    is_method: bool,
    /// True for `[constructor]` — signals the trait return type +
    /// dispatcher return-encoding.
    is_constructor: bool,
    /// The WIT-side resource name (`link`, `compressor`, …) when
    /// this func is a resource method/static/constructor. Used by
    /// the dispatcher's return-encoding to call
    /// `ctx.new_host_resource(iface, resource_name, rep)` for
    /// Constructor returns — Slice 3j (2026-09-29).
    resource_wit_name: Option<String>,
    /// Whether the function returns a value (constructor always
    /// does; freestanding / method / static defer to `func.result`).
    has_return: bool,
    /// Rust-side parameter declarations (`name: Type`), with the
    /// `handle` arg already prepended for methods and the
    /// wit-parser synthesized `self` filtered out.
    sig_params: Vec<String>,
    /// Effective wit-parser params list — the filter applied above
    /// to skip synthesized `self`. Same list used to decode args
    /// in the dispatcher.
    params_to_emit: Vec<&'f wit_parser::Param>,
    /// The wit_parser return type, if any — Slice 3k dispatcher
    /// needs to walk this for resource-aware lowering.
    return_ty: Option<Type>,
}

/// Entry point: given a resolved WIT world, emit Rust type
/// definitions + Value roundtrip impls.
///
/// Consumers construct this with a `Resolve` (from
/// `wit_parser::Resolve::push_file` or equivalent) + the world
/// they want to generate for.
pub struct Bindgen<'a> {
    resolve: &'a Resolve,
    world: WorldId,
    /// Slice 3e (2026-09-28) — final Rust name per WIT
    /// TypeId, computed lazily on first
    /// [`Bindgen::rust_name_for`] call inside
    /// [`Bindgen::generate`]. Aliases inherit their target's
    /// name; names that would collide across interfaces are
    /// disambiguated by prefixing with the owning
    /// interface's Pascal name.
    type_names: OnceCell<BTreeMap<TypeId, String>>,
}

impl<'a> Bindgen<'a> {
    /// Construct the emitter over a resolved WIT world.
    pub fn new(resolve: &'a Resolve, world: WorldId) -> Self {
        Self {
            resolve,
            world,
            type_names: OnceCell::new(),
        }
    }

    /// Emit Rust source for every named type reachable from
    /// the world.
    ///
    /// The generated code:
    /// - lives in a nested module tree matching the WIT
    ///   package path,
    /// - declares one Rust item per named WIT type,
    /// - includes `TryFrom<Value>` / `From<T> for Value`
    ///   impls per type.
    ///
    /// Consumers wrap the output in a module or emit it into
    /// their own crate.
    pub fn generate(&self) -> Result<String> {
        let mut out = String::new();
        writeln!(
            out,
            "// Emitted by wasmos-runtime-bindgen — do not edit by hand.\n\
             // Regenerate via the bindgen! macro (Slice 2+).\n"
        )
        .unwrap();

        let types = self.reachable_named_types()?;

        // Slice 3e (2026-09-28) — populate `type_names` with
        // final Rust names, disambiguating cross-interface
        // collisions.
        self.build_type_names(&types)?;

        for id in types {
            self.emit_type(id, &mut out)
                .with_context(|| format!("emitting type {id:?}"))?;
            writeln!(out).unwrap();
        }

        // Slice 2: per imported interface, emit a module with
        // trait + dispatcher + add_to_host_imports.
        self.emit_host_imports(&mut out)?;

        // Slice 3: emit the world-level guest-export accessors.
        self.emit_guest_exports(&mut out)?;

        Ok(out)
    }

    /// Slice 3 (2026-09-28) — emit guest-export accessors.
    ///
    /// For the world itself, emit a struct wrapping
    /// `&mut Instance` with:
    /// - Per top-level exported function: `async fn call_<name>`.
    /// - Per exported interface: nested accessor method
    ///   (deferred to a later slice — most workloads today
    ///   export top-level functions, and the pattern's the
    ///   same modulo an extra module layer).
    fn emit_guest_exports(&self, out: &mut String) -> Result<()> {
        let world = self
            .resolve
            .worlds
            .get(self.world)
            .ok_or_else(|| anyhow!("world id not present in resolve"))?;

        let world_name = rust_type_name(&world.name);
        writeln!(out).unwrap();
        writeln!(
            out,
            "/// World `{}` — typed accessors over an instantiated component's exports.",
            world.name
        )
        .unwrap();
        writeln!(out, "pub struct {world_name}<'a> {{").unwrap();
        writeln!(
            out,
            "    instance: &'a mut ::wasmos_runtime_api::Instance,"
        )
        .unwrap();
        writeln!(out, "}}").unwrap();
        writeln!(out).unwrap();

        writeln!(out, "impl<'a> {world_name}<'a> {{").unwrap();
        writeln!(
            out,
            "    /// Wrap an instantiated `Instance` in the typed world accessor."
        )
        .unwrap();
        writeln!(
            out,
            "    pub fn new(instance: &'a mut ::wasmos_runtime_api::Instance) -> Self {{"
        )
        .unwrap();
        writeln!(out, "        Self {{ instance }}").unwrap();
        writeln!(out, "    }}").unwrap();

        // Per top-level exported function
        for item in world.exports.values() {
            if let wit_parser::WorldItem::Function(f) = item {
                self.emit_export_function(f, out)?;
            }
        }

        // Slice 3b (2026-09-28) — per exported INTERFACE,
        // emit an accessor method on the world struct that
        // returns a struct wrapping the instance with typed
        // methods for each function in the interface.
        //
        // Motivating shape (matches wasmtime bindgen):
        //     let iface = bindings.zenoh_runtime_link();
        //     let addr = iface.call_local_address(&mut store, resource)?;
        //
        // The wasmos version:
        //     let iface = bindings.zenoh_runtime_link();
        //     let addr = iface.call_local_address(resource).await?;
        //
        // Resource-method dispatch (`[method]link.foo`) is
        // still deferred — pilot findings 2026-09-28 note
        // that as a separate arc.
        for item in world.exports.values() {
            if let wit_parser::WorldItem::Interface { id, .. } = item {
                self.emit_export_interface_accessor(*id, out)?;
            }
        }

        writeln!(out, "}}").unwrap();

        // Emit each exported interface's accessor struct
        // implementation after the world impl block closes,
        // because they live at top level.
        for item in world.exports.values() {
            if let wit_parser::WorldItem::Interface { id, .. } = item {
                self.emit_export_interface_struct(*id, out)?;
            }
        }

        Ok(())
    }

    fn emit_export_interface_accessor(
        &self,
        id: wit_parser::InterfaceId,
        out: &mut String,
    ) -> Result<()> {
        let iface = &self.resolve.interfaces[id];
        let iface_name = iface
            .name
            .as_deref()
            .ok_or_else(|| anyhow!("export interface has no name"))?;
        let (pkg_ns, pkg_name, _) = self.package_for(iface.package)?;
        let method_name = format!(
            "{}_{}_{}",
            rust_ident(pkg_ns),
            rust_ident(pkg_name),
            rust_ident(iface_name)
        );
        let struct_name = format!(
            "{}{}{}",
            rust_type_name(pkg_ns),
            rust_type_name(pkg_name),
            rust_type_name(iface_name)
        );

        writeln!(out).unwrap();
        writeln!(
            out,
            "    /// Access exported interface `{}:{}/{}`.",
            pkg_ns, pkg_name, iface_name
        )
        .unwrap();
        writeln!(
            out,
            "    pub fn {method_name}(&mut self) -> {struct_name}<'_> {{"
        )
        .unwrap();
        writeln!(
            out,
            "        {struct_name} {{ instance: &mut *self.instance }}"
        )
        .unwrap();
        writeln!(out, "    }}").unwrap();
        Ok(())
    }

    fn emit_export_interface_struct(
        &self,
        id: wit_parser::InterfaceId,
        out: &mut String,
    ) -> Result<()> {
        let iface = &self.resolve.interfaces[id];
        let iface_name = iface
            .name
            .as_deref()
            .ok_or_else(|| anyhow!("export interface has no name"))?;
        let (pkg_ns, pkg_name, pkg_version) = self.package_for(iface.package)?;
        let struct_name = format!(
            "{}{}{}",
            rust_type_name(pkg_ns),
            rust_type_name(pkg_name),
            rust_type_name(iface_name)
        );
        let canonical = match pkg_version {
            Some(v) => format!("{pkg_ns}:{pkg_name}/{iface_name}@{v}"),
            None => format!("{pkg_ns}:{pkg_name}/{iface_name}"),
        };

        writeln!(out).unwrap();
        writeln!(
            out,
            "/// Exported interface `{canonical}` — typed accessors."
        )
        .unwrap();
        writeln!(out, "pub struct {struct_name}<'a> {{").unwrap();
        writeln!(
            out,
            "    instance: &'a mut ::wasmos_runtime_api::Instance,"
        )
        .unwrap();
        writeln!(out, "}}").unwrap();
        writeln!(out).unwrap();

        writeln!(out, "impl<'a> {struct_name}<'a> {{").unwrap();
        for (_, func) in &iface.functions {
            match &func.kind {
                wit_parser::FunctionKind::Freestanding => {
                    self.emit_qualified_export_function(&canonical, func, out)?;
                }
                wit_parser::FunctionKind::Method(resource_id) => {
                    // Slice 3c (2026-09-28) — resource-instance
                    // method. The consumer calls
                    // `iface.call_link_write(&mut self, resource,
                    // bytes)` — resource handle is the first
                    // explicit arg.
                    self.emit_resource_method(
                        &canonical,
                        func,
                        *resource_id,
                        ResourceMethodKind::Method,
                        out,
                    )?;
                }
                wit_parser::FunctionKind::Static(resource_id) => {
                    self.emit_resource_method(
                        &canonical,
                        func,
                        *resource_id,
                        ResourceMethodKind::Static,
                        out,
                    )?;
                }
                wit_parser::FunctionKind::Constructor(resource_id) => {
                    self.emit_resource_method(
                        &canonical,
                        func,
                        *resource_id,
                        ResourceMethodKind::Constructor,
                        out,
                    )?;
                }
                wit_parser::FunctionKind::AsyncFreestanding
                | wit_parser::FunctionKind::AsyncMethod(_)
                | wit_parser::FunctionKind::AsyncStatic(_) => {
                    // Async function kinds — Slice 5's ctx
                    // threading already handles async, but the
                    // WIT-level async marker is a separate
                    // dimension. Deferred.
                    writeln!(
                        out,
                        "    // Skipped WIT async function `{}` — async WIT lands in a later slice.",
                        func.name
                    )
                    .unwrap();
                }
            }
        }
        writeln!(out, "}}").unwrap();
        Ok(())
    }

    fn emit_resource_method(
        &self,
        iface_canonical: &str,
        func: &wit_parser::Function,
        resource_id: wit_parser::TypeId,
        kind: ResourceMethodKind,
        out: &mut String,
    ) -> Result<()> {
        let resource_def = &self.resolve.types[resource_id];
        let resource_wit_name = resource_def
            .name
            .as_deref()
            .ok_or_else(|| anyhow!("resource has no name"))?;
        // Rust-side Pascal name goes through Slice 3e's
        // disambiguated `type_names` map (may be prefixed
        // with the owning interface Pascal on collision).
        let resource_pascal = self.rust_name_for(resource_id)?;
        let resource_snake = rust_ident(resource_wit_name);

        // wit-parser stores the WIT-style qualified name on
        // Function.name for resource methods:
        //   Method:      "[method]<res>.<method>"
        //   Static:      "[static]<res>.<method>"
        //   Constructor: "[constructor]<res>"
        //
        // Strip the prefix + resource name to get just the
        // local method name for the Rust ident.
        let local_name = match kind {
            ResourceMethodKind::Method => func
                .name
                .strip_prefix("[method]")
                .and_then(|s| s.strip_prefix(resource_wit_name))
                .and_then(|s| s.strip_prefix('.'))
                .unwrap_or(&func.name),
            ResourceMethodKind::Static => func
                .name
                .strip_prefix("[static]")
                .and_then(|s| s.strip_prefix(resource_wit_name))
                .and_then(|s| s.strip_prefix('.'))
                .unwrap_or(&func.name),
            ResourceMethodKind::Constructor => "new",
        };

        // Method ident convention (matches wasmtime bindgen):
        //   Method / Static: call_<resource>_<method>
        //   Constructor:     call_<resource>_new
        let method_ident = format!(
            "call_{}_{}",
            resource_snake,
            if kind == ResourceMethodKind::Constructor {
                "new".to_string()
            } else {
                rust_ident(local_name)
            }
        );

        // Wire-level export name — wit-parser already stores
        // the full "[method]link.write" form on Function.name,
        // so we can just use it directly for methods and
        // statics. Constructor gets "[constructor]<res>".
        let wire_export = match kind {
            ResourceMethodKind::Method | ResourceMethodKind::Static => {
                format!("{iface_canonical}#{}", func.name)
            }
            ResourceMethodKind::Constructor => {
                format!("{iface_canonical}#[constructor]{resource_wit_name}")
            }
        };

        // For methods, wit-parser puts the implicit `self`
        // handle as the FIRST entry in func.params (named
        // "self"). For static/constructor there's no self.
        // We rename the WIT-side "self" (a Rust keyword) to
        // "handle" for consumer ergonomics — same as
        // wasmtime bindgen does.
        let mut all_params: Vec<String> = Vec::new();
        let params_to_emit: Vec<&wit_parser::Param> = if kind == ResourceMethodKind::Method
        {
            // Skip the "self" param — we'll insert a renamed
            // "handle" arg below.
            all_params.push(format!(
                "handle: ::wasmos_runtime_api::Resource<{resource_pascal}>"
            ));
            func.params
                .iter()
                .filter(|p| p.name != "self")
                .collect()
        } else {
            func.params.iter().collect()
        };
        for p in &params_to_emit {
            let pname = rust_ident(&p.name);
            let pty = self.emit_type_ref(&p.ty)?;
            all_params.push(format!("{pname}: {pty}"));
        }

        let ret = match kind {
            ResourceMethodKind::Constructor => {
                // Constructor return type is always Resource<Self>
                format!("::wasmos_runtime_api::Resource<{resource_pascal}>")
            }
            _ => match &func.result {
                Some(ty) => self.emit_type_ref(ty)?,
                None => "()".to_string(),
            },
        };

        writeln!(out).unwrap();
        let doc_marker = match kind {
            ResourceMethodKind::Method => "[method]",
            ResourceMethodKind::Static => "[static]",
            ResourceMethodKind::Constructor => "[constructor]",
        };
        writeln!(
            out,
            "    /// WIT `{doc_marker}{resource_wit_name}{}`.",
            if kind == ResourceMethodKind::Constructor {
                String::new()
            } else {
                // `local_name` was derived above by stripping the
                // WIT-canonical prefix off `func.name` — using it
                // here avoids the double `[method]link.[method]link.mtu`
                // shape.
                format!(".{local_name}")
            }
        )
        .unwrap();
        let self_and_params = if all_params.is_empty() {
            "&mut self".to_string()
        } else {
            format!("&mut self, {}", all_params.join(", "))
        };
        writeln!(
            out,
            "    pub async fn {method_ident}({self_and_params}) -> ::wasmos_runtime_api::RuntimeResult<{ret}> {{"
        )
        .unwrap();
        writeln!(
            out,
            "        let args: ::std::vec::Vec<::wasmos_runtime_api::Value> = vec!["
        )
        .unwrap();
        if kind == ResourceMethodKind::Method {
            writeln!(
                out,
                "            <::wasmos_runtime_api::Value>::from(handle),"
            )
            .unwrap();
        }
        // Args-encoding uses the SAME filtered param list as the
        // Rust signature — iterating raw `func.params` here would
        // include the wit-parser synthesized `self` entry (already
        // covered by the `handle` line above for methods) and
        // produce `Value::from(self_)` referring to a name that
        // doesn't exist in scope.
        for p in &params_to_emit {
            let pname = rust_ident(&p.name);
            writeln!(
                out,
                "            <::wasmos_runtime_api::Value>::from({pname}),"
            )
            .unwrap();
        }
        writeln!(out, "        ];").unwrap();
        writeln!(
            out,
            "        let out = self.instance.call_export(\"{wire_export}\", &args).await?;"
        )
        .unwrap();

        // Decode return. Constructor always returns Resource<Self>;
        // other kinds may return unit or a typed value.
        if kind == ResourceMethodKind::Constructor || func.result.is_some() {
            writeln!(out, "        let mut out_iter = out.into_iter();").unwrap();
            writeln!(
                out,
                "        let ret = out_iter.next().ok_or_else(|| ::wasmos_runtime_api::RuntimeError::msg(\"{wire_export}: expected 1 return value\"))?;"
            )
            .unwrap();
            writeln!(out, "        let ret = <{ret}>::try_from(ret)?;").unwrap();
            writeln!(out, "        Ok(ret)").unwrap();
        } else {
            writeln!(out, "        let _ = out;").unwrap();
            writeln!(out, "        Ok(())").unwrap();
        }
        writeln!(out, "    }}").unwrap();
        Ok(())
    }

    fn emit_qualified_export_function(
        &self,
        iface_canonical: &str,
        func: &wit_parser::Function,
        out: &mut String,
    ) -> Result<()> {
        let m_name = format!("call_{}", rust_ident(&func.name));
        let params: Vec<String> = func
            .params
            .iter()
            .map(|p| -> Result<String> {
                let pname = rust_ident(&p.name);
                let pty = self.emit_type_ref(&p.ty)?;
                Ok(format!("{pname}: {pty}"))
            })
            .collect::<Result<_>>()?;
        let ret = match &func.result {
            Some(ty) => self.emit_type_ref(ty)?,
            None => "()".to_string(),
        };

        // Qualified export name — `pkg:ns/iface@ver#method`.
        let qualified = format!("{iface_canonical}#{}", func.name);

        writeln!(out).unwrap();
        writeln!(out, "    /// WIT export `{}.{}`.", iface_canonical, func.name).unwrap();
        let self_and_params = if params.is_empty() {
            "&mut self".to_string()
        } else {
            format!("&mut self, {}", params.join(", "))
        };
        writeln!(
            out,
            "    pub async fn {m_name}({self_and_params}) -> ::wasmos_runtime_api::RuntimeResult<{ret}> {{"
        )
        .unwrap();
        writeln!(
            out,
            "        let args: ::std::vec::Vec<::wasmos_runtime_api::Value> = vec!["
        )
        .unwrap();
        for p in &func.params {
            let pname = rust_ident(&p.name);
            writeln!(
                out,
                "            <::wasmos_runtime_api::Value>::from({pname}),"
            )
            .unwrap();
        }
        writeln!(out, "        ];").unwrap();
        writeln!(
            out,
            "        let out = self.instance.call_export(\"{qualified}\", &args).await?;"
        )
        .unwrap();
        match &func.result {
            Some(_) => {
                writeln!(out, "        let mut out_iter = out.into_iter();").unwrap();
                writeln!(
                    out,
                    "        let ret = out_iter.next().ok_or_else(|| ::wasmos_runtime_api::RuntimeError::msg(\"{qualified}: expected 1 return value\"))?;"
                )
                .unwrap();
                writeln!(out, "        let ret = <{ret}>::try_from(ret)?;").unwrap();
                writeln!(out, "        Ok(ret)").unwrap();
            }
            None => {
                writeln!(out, "        let _ = out;").unwrap();
                writeln!(out, "        Ok(())").unwrap();
            }
        }
        writeln!(out, "    }}").unwrap();
        Ok(())
    }

    fn emit_export_function(
        &self,
        func: &wit_parser::Function,
        out: &mut String,
    ) -> Result<()> {
        let m_name = format!("call_{}", rust_ident(&func.name));
        let params: Vec<String> = func
            .params
            .iter()
            .map(|p| -> Result<String> {
                let pname = rust_ident(&p.name);
                let pty = self.emit_type_ref(&p.ty)?;
                Ok(format!("{pname}: {pty}"))
            })
            .collect::<Result<_>>()?;
        let ret = match &func.result {
            Some(ty) => self.emit_type_ref(ty)?,
            None => "()".to_string(),
        };

        writeln!(out).unwrap();
        writeln!(out, "    /// WIT export `{}`.", func.name).unwrap();
        let self_and_params = if params.is_empty() {
            "&mut self".to_string()
        } else {
            format!("&mut self, {}", params.join(", "))
        };
        writeln!(
            out,
            "    pub async fn {m_name}({self_and_params}) -> ::wasmos_runtime_api::RuntimeResult<{ret}> {{"
        )
        .unwrap();

        // Encode arguments.
        writeln!(
            out,
            "        let args: ::std::vec::Vec<::wasmos_runtime_api::Value> = vec!["
        )
        .unwrap();
        for p in &func.params {
            let pname = rust_ident(&p.name);
            writeln!(
                out,
                "            <::wasmos_runtime_api::Value>::from({pname}),"
            )
            .unwrap();
        }
        writeln!(out, "        ];").unwrap();

        // Call.
        writeln!(
            out,
            "        let out = self.instance.call_export(\"{}\", &args).await?;",
            func.name
        )
        .unwrap();

        // Decode return.
        match &func.result {
            Some(_) => {
                writeln!(out, "        let mut out_iter = out.into_iter();").unwrap();
                writeln!(
                    out,
                    "        let ret = out_iter.next().ok_or_else(|| ::wasmos_runtime_api::RuntimeError::msg(\"{}: expected 1 return value, got 0\"))?;",
                    func.name
                )
                .unwrap();
                writeln!(out, "        let ret = <{ret}>::try_from(ret)?;").unwrap();
                writeln!(out, "        Ok(ret)").unwrap();
            }
            None => {
                writeln!(out, "        let _ = out;").unwrap();
                writeln!(out, "        Ok(())").unwrap();
            }
        }

        writeln!(out, "    }}").unwrap();

        Ok(())
    }

    /// Slice 2 (2026-09-28) — emit host-import interfaces.
    ///
    /// For each interface in the world's `import` list, emits
    /// a module containing:
    /// - `Host` trait — one async method per WIT function.
    /// - `Dispatcher<T: Host>` struct impl'ing
    ///   `wasmos_runtime_api::HostCall`.
    /// - `add_to_host_imports<T>(HostImports, Arc<T>)
    ///   → HostImports` — registers Dispatcher.
    /// - `IFACE_NAME` const — WIT-canonical identity.
    ///
    /// The generated code is grouped by WIT package path
    /// (`demo::example::greet` for `demo:example/greet@0.1.0`).
    fn emit_host_imports(&self, out: &mut String) -> Result<()> {
        let world = self
            .resolve
            .worlds
            .get(self.world)
            .ok_or_else(|| anyhow!("world id not present in resolve"))?;

        // Slice 3e/3f (2026-09-28) — two-level grouping by
        // (namespace → { package → [interfaces] }) so multiple
        // packages under the same namespace share ONE
        // `pub mod ns { ... }` wrapper. Emitting `pub mod ns`
        // twice (once per package) would be a Rust E0428
        // duplicate-item error.
        use std::collections::BTreeMap;
        let mut by_ns: BTreeMap<String, BTreeMap<String, Vec<wit_parser::InterfaceId>>> =
            BTreeMap::new();
        for item in world.imports.values() {
            if let wit_parser::WorldItem::Interface { id, .. } = item {
                let iface = &self.resolve.interfaces[*id];
                let (ns, pkg, _) = self.package_for(iface.package)?;
                by_ns
                    .entry(ns.to_string())
                    .or_default()
                    .entry(pkg.to_string())
                    .or_default()
                    .push(*id);
            }
        }

        for (ns, pkgs) in by_ns {
            let mod_ns = rust_ident(&ns);
            writeln!(out, "pub mod {mod_ns} {{").unwrap();
            for (pkg, ids) in pkgs {
                let mod_pkg = rust_ident(&pkg);
                writeln!(out, "    pub mod {mod_pkg} {{").unwrap();
                for id in ids {
                    self.emit_import_interface_body(id, out)?;
                }
                writeln!(out, "    }}").unwrap();
            }
            writeln!(out, "}}").unwrap();
        }

        Ok(())
    }

    /// Slice 3d (2026-09-28) — per-function shape metadata used by
    /// the imports-side trait + dispatcher.
    ///
    /// Freestanding + resource Method/Static/Constructor share ~90%
    /// of the trait / dispatcher emission logic, but differ in name
    /// mangling, wire-key spelling, self-handle handling, and
    /// constructor's return type. Computing everything up front
    /// keeps both loops small and consistent.
    fn resolve_import_func_shape<'f>(
        &self,
        func: &'f wit_parser::Function,
    ) -> Result<ImportFuncShape<'f>> {
        use wit_parser::FunctionKind;
        let (rust_method_name, wire_name, resource_pascal, is_method, is_constructor);
        let mut resource_wit_name: Option<String> = None;
        let params_to_emit: Vec<&'f wit_parser::Param>;
        let mut sig_params: Vec<String> = Vec::new();

        match func.kind {
            FunctionKind::Freestanding | FunctionKind::AsyncFreestanding => {
                rust_method_name = rust_ident(&func.name);
                wire_name = func.name.clone();
                resource_pascal = None;
                is_method = false;
                is_constructor = false;
                params_to_emit = func.params.iter().collect();
                for p in &params_to_emit {
                    let pname = rust_ident(&p.name);
                    let pty = self.emit_type_ref(&p.ty)?;
                    sig_params.push(format!("{pname}: {pty}"));
                }
            }
            FunctionKind::Method(rid)
            | FunctionKind::AsyncMethod(rid)
            | FunctionKind::Static(rid)
            | FunctionKind::AsyncStatic(rid)
            | FunctionKind::Constructor(rid) => {
                let rdef = &self.resolve.types[rid];
                let rname = rdef
                    .name
                    .as_deref()
                    .ok_or_else(|| anyhow!("resource has no name"))?;
                // Slice 3e — go through the disambiguation map.
                let rpascal = self.rust_name_for(rid)?;
                let rsnake = rust_ident(rname);
                resource_wit_name = Some(rname.to_string());
                is_constructor = matches!(func.kind, FunctionKind::Constructor(_));
                is_method = matches!(
                    func.kind,
                    FunctionKind::Method(_) | FunctionKind::AsyncMethod(_)
                );
                // Strip WIT-canonical prefix off func.name to get
                // the bare method name.
                let local = if is_constructor {
                    "new"
                } else {
                    let stripped = if is_method {
                        func.name.strip_prefix("[method]")
                    } else {
                        func.name.strip_prefix("[static]")
                    };
                    stripped
                        .and_then(|s| s.strip_prefix(rname))
                        .and_then(|s| s.strip_prefix('.'))
                        .unwrap_or(&func.name)
                };
                rust_method_name = format!("{rsnake}_{}", rust_ident(local));
                wire_name = if is_constructor {
                    format!("[constructor]{rname}")
                } else {
                    func.name.clone()
                };
                resource_pascal = Some(rpascal.clone());
                if is_method {
                    // Explicit `handle: Resource<T>` first arg;
                    // skip the wit-parser synthesized `self`.
                    sig_params.push(format!(
                        "handle: ::wasmos_runtime_api::Resource<{rpascal}>"
                    ));
                    params_to_emit = func
                        .params
                        .iter()
                        .filter(|p| p.name != "self")
                        .collect();
                } else {
                    params_to_emit = func.params.iter().collect();
                }
                for p in &params_to_emit {
                    let pname = rust_ident(&p.name);
                    let pty = self.emit_type_ref(&p.ty)?;
                    sig_params.push(format!("{pname}: {pty}"));
                }
            }
        }
        Ok(ImportFuncShape {
            rust_method_name,
            wire_name,
            resource_pascal,
            is_method,
            is_constructor,
            resource_wit_name,
            has_return: func.result.is_some() || matches!(func.kind, wit_parser::FunctionKind::Constructor(_)),
            sig_params,
            params_to_emit,
            return_ty: func.result,
        })
    }

    fn emit_import_interface_body(
        &self,
        id: wit_parser::InterfaceId,
        out: &mut String,
    ) -> Result<()> {
        let iface = &self.resolve.interfaces[id];
        let iface_name = iface
            .name
            .as_deref()
            .ok_or_else(|| anyhow!("import interface has no name"))?;
        let (pkg_ns, pkg_name, pkg_version) = self.package_for(iface.package)?;

        // WIT-canonical interface name for HostImports registration.
        let canonical = match pkg_version {
            Some(v) => format!("{pkg_ns}:{pkg_name}/{iface_name}@{v}"),
            None => format!("{pkg_ns}:{pkg_name}/{iface_name}"),
        };

        let mod_iface = rust_ident(iface_name);
        writeln!(out, "        pub mod {mod_iface} {{").unwrap();
        writeln!(
            out,
            "            //! Host-import bindings for `{canonical}`."
        )
        .unwrap();
        writeln!(
            out,
            "            //! Generated by wasmos-runtime-bindgen Slice 2."
        )
        .unwrap();
        // Slice 3f (2026-09-28) — pull the outer scope's type
        // declarations (Link, LinkError, Reliability, …) into
        // this nested mod so `Resource<Link>` and other refs in
        // the trait body resolve. Everything reachable from the
        // world lives at the top of the emitted file. The mod
        // tree is `<ns>::<pkg>::<iface>` (three levels), so
        // `super::super::super` reaches the top.
        writeln!(out, "            use super::super::super::*;").unwrap();

        writeln!(
            out,
            "            /// WIT-canonical interface identity."
        )
        .unwrap();
        writeln!(
            out,
            "            pub const IFACE_NAME: &str = \"{canonical}\";"
        )
        .unwrap();
        writeln!(out).unwrap();

        // Precompute per-function shape metadata — Slice 3d
        // (2026-09-28) — routes freestanding vs. resource
        // Method/Static/Constructor uniformly through the trait +
        // dispatcher loops below.
        let shapes: Vec<ImportFuncShape<'_>> = iface
            .functions
            .iter()
            .map(|(_, f)| self.resolve_import_func_shape(f))
            .collect::<Result<_>>()?;

        // Trait.
        writeln!(out, "            #[::wasmos_runtime_api::async_trait]").unwrap();
        writeln!(
            out,
            "            pub trait Host: ::core::marker::Send + ::core::marker::Sync + 'static {{"
        )
        .unwrap();
        for (shape, (_, func)) in shapes.iter().zip(iface.functions.iter()) {
            writeln!(out, "                /// WIT `{}`", func.name).unwrap();
            // Slice 5 (2026-09-28) — HostCallContext is the
            // first arg of every host method so consumers can
            // read deadline / cancelled / task_id.
            let sig_params = if shape.sig_params.is_empty() {
                "&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>".to_string()
            } else {
                format!(
                    "&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, {}",
                    shape.sig_params.join(", ")
                )
            };
            let ret = if shape.is_constructor {
                shape
                    .resource_pascal
                    .as_deref()
                    .map(|p| format!("::wasmos_runtime_api::Resource<{p}>"))
                    .unwrap_or_else(|| "()".to_string())
            } else {
                match &func.result {
                    Some(ty) => self.emit_type_ref(ty)?,
                    None => "()".to_string(),
                }
            };
            writeln!(
                out,
                "                async fn {m_name}({sig_params}) -> ::wasmos_runtime_api::RuntimeResult<{ret}>;",
                m_name = shape.rust_method_name
            )
            .unwrap();
        }
        writeln!(out, "            }}").unwrap();
        writeln!(out).unwrap();

        // Dispatcher.
        writeln!(
            out,
            "            /// Wraps a `Host` impl into a `HostCall` dispatcher."
        )
        .unwrap();
        writeln!(
            out,
            "            pub struct Dispatcher<T: Host> {{ pub impl_: ::std::sync::Arc<T> }}"
        )
        .unwrap();
        writeln!(out).unwrap();
        writeln!(
            out,
            "            impl<T: Host> ::core::fmt::Debug for Dispatcher<T> {{"
        )
        .unwrap();
        writeln!(
            out,
            "                fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{"
        )
        .unwrap();
        writeln!(
            out,
            "                    f.debug_struct(\"Dispatcher\").finish_non_exhaustive()"
        )
        .unwrap();
        writeln!(out, "                }}").unwrap();
        writeln!(out, "            }}").unwrap();
        writeln!(out).unwrap();

        writeln!(out, "            #[::wasmos_runtime_api::async_trait]").unwrap();
        writeln!(
            out,
            "            impl<T: Host> ::wasmos_runtime_api::HostCall for Dispatcher<T> {{"
        )
        .unwrap();
        writeln!(
            out,
            "                async fn call(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, method: &str, args: ::std::vec::Vec<::wasmos_runtime_api::Value>) -> ::wasmos_runtime_api::RuntimeResult<::std::vec::Vec<::wasmos_runtime_api::Value>> {{"
        )
        .unwrap();
        writeln!(out, "                    match method {{").unwrap();
        for shape in &shapes {
            // Wire-arg count = handle (if method) + explicit
            // rust-visible params. Freestanding + static +
            // constructor: just params_to_emit.
            let wire_arg_count =
                shape.params_to_emit.len() + if shape.is_method { 1 } else { 0 };
            writeln!(
                out,
                "                        \"{}\" => {{",
                shape.wire_name
            )
            .unwrap();
            writeln!(
                out,
                "                            if args.len() != {wire_arg_count} {{"
            )
            .unwrap();
            writeln!(
                out,
                "                                return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{canonical}.{}: expected {wire_arg_count} args, got {{}}\", args.len())));",
                shape.wire_name
            )
            .unwrap();
            writeln!(out, "                            }}").unwrap();
            writeln!(
                out,
                "                            let mut args_iter = args.into_iter();"
            )
            .unwrap();
            let mut arg_names: Vec<String> = Vec::new();
            if shape.is_method {
                let rpascal = shape.resource_pascal.as_deref().unwrap_or("_");
                // Slice 3j runtime follow-on (2026-09-29) — the
                // Value::Resource the guest sent carries an
                // adapter-minted handle_id, NOT the `rep` the
                // constructor recorded (they diverge because
                // register_resource assigns a fresh handle_id
                // per lift). Consumer state keyed by
                // Resource::handle() would look up the wrong id.
                // Recover the original `rep` via
                // `ctx.resource_rep(&value)` and hand THAT to the
                // host trait wrapped as Resource<T>.
                writeln!(
                    out,
                    "                            let handle_val = args_iter.next().unwrap();"
                )
                .unwrap();
                writeln!(
                    out,
                    "                            let handle_rep = _ctx.resource_rep(&handle_val)?;"
                )
                .unwrap();
                writeln!(
                    out,
                    "                            let handle = ::wasmos_runtime_api::Resource::<{rpascal}>::from_raw(handle_rep, false);"
                )
                .unwrap();
                arg_names.push("handle".to_string());
            }
            for p in &shape.params_to_emit {
                let pname = rust_ident(&p.name);
                // Slice 3l (2026-09-29) — args-side recursive
                // resource-aware lifting. For Resource<T> args
                // (directly, or inside Result/Option/List/Tuple)
                // we go through `_ctx.resource_rep(&val)` to
                // recover the constructor's original `rep`
                // rather than the wasmtime-minted per-lift
                // handle_id — mirrors the return-side Slice 3k
                // walker. Non-resource types keep the fast
                // `TryFrom<Value>` path.
                if self.ty_contains_resource(&p.ty)? {
                    let lift_expr = self
                        .emit_value_lift_expr("args_iter.next().unwrap()", &p.ty)?;
                    writeln!(
                        out,
                        "                            let {pname} = {lift_expr};"
                    )
                    .unwrap();
                } else {
                    let pty = self.emit_type_ref(&p.ty)?;
                    writeln!(
                        out,
                        "                            let {pname} = <{pty}>::try_from(args_iter.next().unwrap())?;"
                    )
                    .unwrap();
                }
                arg_names.push(pname);
            }
            // Slice 5 — ctx threads through as the first arg.
            let call_args = if arg_names.is_empty() {
                "_ctx".to_string()
            } else {
                format!("_ctx, {}", arg_names.join(", "))
            };
            writeln!(
                out,
                "                            let ret = self.impl_.{m_name}({call_args}).await?;",
                m_name = shape.rust_method_name
            )
            .unwrap();
            if shape.has_return {
                // Slice 3j/3k (2026-09-29) — Constructor returns
                // AND any other position that produces a
                // `Resource<T>` need to route through
                // `ctx.new_host_resource` so the adapter registers
                // the fresh handle in its per-instance store.
                // `Value::from(Resource<T>)` stubs `store_id: 0`
                // which the adapter rightly rejects.
                if shape.is_constructor {
                    if let Some(res_name) = &shape.resource_wit_name {
                        writeln!(
                            out,
                            "                            let val = _ctx.new_host_resource(IFACE_NAME, \"{res_name}\", ret.handle())?;"
                        )
                        .unwrap();
                        writeln!(
                            out,
                            "                            Ok(vec![val])"
                        )
                        .unwrap();
                    } else {
                        writeln!(
                            out,
                            "                            Ok(vec![<::wasmos_runtime_api::Value>::from(ret)])"
                        )
                        .unwrap();
                    }
                } else if let Some(func_ret) = &shape.return_ty {
                    // Slice 3k — recursive resource-aware
                    // lowering for Static + Method + freestanding
                    // returns that put a Resource<T> anywhere in
                    // the return shape. `ty_contains_resource`
                    // gates it so non-resource returns keep the
                    // fast `Value::from(ret)` path.
                    if self.ty_contains_resource(func_ret)? {
                        let expr = self.emit_value_lower_expr("ret", func_ret, &canonical)?;
                        writeln!(out, "                            let val = {expr};").unwrap();
                        writeln!(
                            out,
                            "                            Ok(vec![val])"
                        )
                        .unwrap();
                    } else {
                        writeln!(
                            out,
                            "                            Ok(vec![<::wasmos_runtime_api::Value>::from(ret)])"
                        )
                        .unwrap();
                    }
                } else {
                    writeln!(
                        out,
                        "                            Ok(vec![<::wasmos_runtime_api::Value>::from(ret)])"
                    )
                    .unwrap();
                }
            } else {
                writeln!(out, "                            let _ = ret;").unwrap();
                writeln!(out, "                            Ok(::std::vec::Vec::new())").unwrap();
            }
            writeln!(out, "                        }},").unwrap();
        }
        writeln!(
            out,
            "                        other => Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{canonical}: unknown method `{{other}}`\")))"
        )
        .unwrap();
        writeln!(out, "                    }}").unwrap();
        writeln!(out, "                }}").unwrap();
        writeln!(out, "            }}").unwrap();
        writeln!(out).unwrap();

        // add_to_host_imports.
        writeln!(
            out,
            "            /// Register an implementation on a `HostImports` set."
        )
        .unwrap();
        writeln!(
            out,
            "            pub fn add_to_host_imports<T: Host>(imports: ::wasmos_runtime_api::HostImports, impl_: ::std::sync::Arc<T>) -> ::wasmos_runtime_api::HostImports {{"
        )
        .unwrap();
        writeln!(
            out,
            "                imports.register(IFACE_NAME, ::std::sync::Arc::new(Dispatcher {{ impl_ }}) as ::std::sync::Arc<dyn ::wasmos_runtime_api::HostCall>)"
        )
        .unwrap();
        writeln!(out, "            }}").unwrap();
        writeln!(out, "        }}").unwrap();

        Ok(())
    }

    fn package_for(
        &self,
        pkg_id: Option<wit_parser::PackageId>,
    ) -> Result<(&str, &str, Option<String>)> {
        let pkg_id = pkg_id.ok_or_else(|| anyhow!("interface not attached to a package"))?;
        let pkg = &self.resolve.packages[pkg_id];
        Ok((
            pkg.name.namespace.as_str(),
            pkg.name.name.as_str(),
            pkg.name.version.as_ref().map(|v| v.to_string()),
        ))
    }

    /// Every named type reachable from the world's imports +
    /// exports. Sorted by TypeId for deterministic output.
    fn reachable_named_types(&self) -> Result<Vec<TypeId>> {
        let world = self
            .resolve
            .worlds
            .get(self.world)
            .ok_or_else(|| anyhow!("world id not present in resolve"))?;

        let mut ids: BTreeSet<TypeId> = BTreeSet::new();

        // Both imports and exports contribute types.
        for (_, item) in world.imports.iter().chain(world.exports.iter()) {
            match item {
                wit_parser::WorldItem::Interface { id, .. } => {
                    let iface = &self.resolve.interfaces[*id];
                    for id in iface.types.values() {
                        self.collect_type_deps(*id, &mut ids);
                    }
                }
                wit_parser::WorldItem::Function(f) => {
                    for p in &f.params {
                        if let Type::Id(id) = &p.ty {
                            self.collect_type_deps(*id, &mut ids);
                        }
                    }
                    if let Some(ty) = &f.result {
                        if let Type::Id(id) = ty {
                            self.collect_type_deps(*id, &mut ids);
                        }
                    }
                }
                wit_parser::WorldItem::Type { id, .. } => {
                    self.collect_type_deps(*id, &mut ids);
                }
            }
        }

        // Sort by insertion order (BTreeSet naturally does this
        // for TypeId's arena index).
        Ok(ids.into_iter().collect())
    }

    fn collect_type_deps(&self, id: TypeId, out: &mut BTreeSet<TypeId>) {
        if !out.insert(id) {
            return;
        }
        let def = &self.resolve.types[id];
        match &def.kind {
            TypeDefKind::Record(r) => {
                for f in &r.fields {
                    if let Type::Id(child) = f.ty {
                        self.collect_type_deps(child, out);
                    }
                }
            }
            TypeDefKind::Variant(v) => {
                for case in &v.cases {
                    if let Some(Type::Id(child)) = &case.ty {
                        self.collect_type_deps(*child, out);
                    }
                }
            }
            TypeDefKind::Tuple(t) => {
                for ty in &t.types {
                    if let Type::Id(child) = ty {
                        self.collect_type_deps(*child, out);
                    }
                }
            }
            TypeDefKind::List(inner) | TypeDefKind::Option(inner) => {
                if let Type::Id(child) = inner {
                    self.collect_type_deps(*child, out);
                }
            }
            TypeDefKind::Result(r) => {
                if let Some(Type::Id(child)) = &r.ok {
                    self.collect_type_deps(*child, out);
                }
                if let Some(Type::Id(child)) = &r.err {
                    self.collect_type_deps(*child, out);
                }
            }
            TypeDefKind::Type(inner) => {
                if let Type::Id(child) = inner {
                    self.collect_type_deps(*child, out);
                }
            }
            _ => {}
        }
    }

    /// Slice 3e (2026-09-28) — compute the final Rust name for
    /// every reachable named type, disambiguating cross-interface
    /// collisions by prefixing with the owning interface's Pascal
    /// name.
    ///
    /// Type aliases (`use iface.{X}` shape — `TypeDefKind::Type(_)`)
    /// inherit the target's final name and are never candidates for
    /// a rename themselves.
    fn build_type_names(&self, types: &[TypeId]) -> Result<()> {
        let mut names: BTreeMap<TypeId, String> = BTreeMap::new();
        // First pass: base Pascal name for non-alias types.
        let mut buckets: BTreeMap<String, Vec<TypeId>> = BTreeMap::new();
        for id in types {
            let def = &self.resolve.types[*id];
            let name = match &def.name {
                Some(n) => n.clone(),
                None => continue,
            };
            // Alias — resolved in the second pass after we know
            // the target's final name.
            if let TypeDefKind::Type(_) = &def.kind {
                continue;
            }
            let pascal = rust_type_name(&name);
            buckets.entry(pascal).or_default().push(*id);
        }
        // Second pass: assign names, prefix on collision.
        for (pascal, ids) in buckets {
            if ids.len() == 1 {
                names.insert(ids[0], pascal);
            } else {
                for tid in ids {
                    let def = &self.resolve.types[tid];
                    let iface_pascal = self.owning_interface_pascal(tid)?;
                    let disambiguated = match iface_pascal {
                        Some(prefix) => format!("{prefix}{pascal}"),
                        // No owning interface (world-level type or
                        // unattached) — keep the base name. In
                        // practice this is rare and shouldn't
                        // collide anyway.
                        None => pascal.clone(),
                    };
                    let _ = def; // silence unused
                    names.insert(tid, disambiguated);
                }
            }
        }
        // Third pass: aliases inherit the target's final name.
        for id in types {
            let def = &self.resolve.types[*id];
            if let TypeDefKind::Type(Type::Id(target_id)) = &def.kind {
                if let Some(target_name) = names.get(target_id) {
                    names.insert(*id, target_name.clone());
                } else if let Some(target_wit) = &self.resolve.types[*target_id].name {
                    // Target was skipped (e.g. resource with no
                    // reachable dependency chain — unlikely but be
                    // safe). Fall back to base Pascal.
                    names.insert(*id, rust_type_name(target_wit));
                }
            } else if !names.contains_key(id) {
                // A named non-alias that wasn't bucketed (e.g.
                // because it has no name — shouldn't happen since
                // we filter above, but be defensive).
                if let Some(n) = &def.name {
                    names.insert(*id, rust_type_name(n));
                }
            }
        }
        self.type_names
            .set(names)
            .map_err(|_| anyhow!("type_names already initialised"))?;
        Ok(())
    }

    /// Find the Pascal-cased name of the interface owning `tid`,
    /// or `None` if the type is not attached to an interface
    /// (world-level types, freestanding declarations).
    fn owning_interface_pascal(&self, tid: TypeId) -> Result<Option<String>> {
        let def = &self.resolve.types[tid];
        let iface_id = match def.owner {
            wit_parser::TypeOwner::Interface(id) => id,
            _ => return Ok(None),
        };
        let iface = &self.resolve.interfaces[iface_id];
        let iface_name = iface
            .name
            .as_deref()
            .ok_or_else(|| anyhow!("owning interface has no name"))?;
        Ok(Some(rust_type_name(iface_name)))
    }

    /// Slice 3e — the final Rust name for a WIT TypeId. Falls
    /// back to `rust_type_name(def.name)` when the type_names
    /// map hasn't been populated (defensive against a test that
    /// bypasses `generate()`).
    fn rust_name_for(&self, id: TypeId) -> Result<String> {
        if let Some(m) = self.type_names.get() {
            if let Some(n) = m.get(&id) {
                return Ok(n.clone());
            }
        }
        let def = &self.resolve.types[id];
        match &def.name {
            Some(n) => Ok(rust_type_name(n)),
            None => Err(anyhow!("rust_name_for on anonymous type")),
        }
    }

    fn emit_type(&self, id: TypeId, out: &mut String) -> Result<()> {
        let def = &self.resolve.types[id];
        if def.name.is_none() {
            return Ok(()); // inline anonymous types don't get standalone decls
        }
        let name = self.rust_name_for(id)?;

        // WIT `use iface.{X}` re-exports a type — wit-parser
        // creates a separate TypeDef with `kind = Type(inner)`
        // pointing at the original. Slice 3e's `type_names` map
        // gives the alias the SAME Rust name as its target, so a
        // `pub type X = X;` emission is both nonsense and a Rust
        // E0428 conflict with the original declaration. Skip
        // silently — the original `pub struct X` (or
        // record/enum/…) is already in scope.
        if let TypeDefKind::Type(Type::Id(target_id)) = &def.kind {
            let target_name = self.rust_name_for(*target_id)?;
            if target_name == name {
                return Ok(());
            }
        }

        // Doc-comment from WIT docs.
        for line in def.docs.contents.iter().flat_map(|s| s.lines()) {
            writeln!(out, "/// {line}").unwrap();
        }
        if def.docs.contents.is_none() {
            writeln!(out, "/// Emitted from WIT type `{}`.", name).unwrap();
        }

        match &def.kind {
            TypeDefKind::Record(r) => self.emit_record(&name, r, out),
            TypeDefKind::Variant(v) => self.emit_variant(&name, v, out),
            TypeDefKind::Enum(e) => self.emit_enum(&name, e, out),
            TypeDefKind::Flags(f) => self.emit_flags(&name, f, out),
            TypeDefKind::Type(inner) => {
                let rhs = self.emit_type_ref(inner)?;
                writeln!(out, "pub type {name} = {rhs};").unwrap();
                Ok(())
            }
            TypeDefKind::Tuple(_)
            | TypeDefKind::List(_)
            | TypeDefKind::Option(_)
            | TypeDefKind::Result(_) => {
                // Composite anonymous types masquerading as
                // named — treat as type alias to the composed
                // form.
                let rhs = self.emit_type_def_body(&def.kind)?;
                writeln!(out, "pub type {name} = {rhs};").unwrap();
                Ok(())
            }
            TypeDefKind::Resource => {
                // Slice 4 (2026-09-28) — emit the resource
                // marker type + Resource<Self> conversions to
                // and from Value.
                //
                // WIT: `resource {name}` becomes a phantom
                // Rust type consumer code uses as
                // `Resource<{name}>`. The marker itself
                // never holds data; handles are opaque u32s
                // owned by the adapter's resource table.
                writeln!(
                    out,
                    "/// WIT resource `{}` — phantom marker type.\n\
                     ///\n\
                     /// Consumers use `wasmos_runtime_api::Resource<{name}>` for\n\
                     /// typed handles. The marker exists only to satisfy the type\n\
                     /// system; instances of `{name}` are never constructed.",
                    name.as_str()
                )
                .unwrap();
                writeln!(out, "#[derive(Debug)]").unwrap();
                writeln!(out, "pub struct {name} {{").unwrap();
                writeln!(
                    out,
                    "    _uninhabited: ::core::marker::PhantomData<fn() -> ()>,"
                )
                .unwrap();
                writeln!(out, "}}").unwrap();
                Ok(())
            }
            TypeDefKind::Handle(_) => {
                // Handle types (own<T> / borrow<T>) don't get
                // stand-alone declarations — they're expressed
                // inline as `Resource<T>` at use sites.
                // Skipping the emission means callers get
                // proper `Resource<T>` refs via emit_type_ref.
                Ok(())
            }
            _ => Err(anyhow!(
                "wasmos-bindgen Slice 1: unsupported TypeDefKind for `{name}`: {:?}",
                def.kind
            )),
        }
    }

    fn emit_record(&self, name: &str, r: &wit_parser::Record, out: &mut String) -> Result<()> {
        writeln!(out, "#[derive(Clone, Debug, PartialEq)]").unwrap();
        writeln!(out, "pub struct {name} {{").unwrap();
        for field in &r.fields {
            let fname = rust_ident(&field.name);
            let fty = self.emit_type_ref(&field.ty)?;
            writeln!(out, "    /// WIT field `{}`", field.name).unwrap();
            writeln!(out, "    pub {fname}: {fty},").unwrap();
        }
        writeln!(out, "}}").unwrap();

        // TryFrom<Value>
        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::TryFrom<::wasmos_runtime_api::Value> for {name} {{"
        )
        .unwrap();
        writeln!(
            out,
            "    type Error = ::wasmos_runtime_api::RuntimeError;"
        )
        .unwrap();
        writeln!(
            out,
            "    fn try_from(v: ::wasmos_runtime_api::Value) -> ::core::result::Result<Self, Self::Error> {{"
        )
        .unwrap();
        writeln!(
            out,
            "        let fields = match v {{ ::wasmos_runtime_api::Value::Record(f) => f, other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{name}: expected Value::Record, got {{other:?}}\"))) }};"
        )
        .unwrap();
        // For each WIT field, look up by name from the record's fields vec.
        for field in &r.fields {
            let fname = rust_ident(&field.name);
            writeln!(
                out,
                "        let {fname} = fields.iter().find(|(k, _)| k == \"{wit}\").map(|(_, v)| v.clone()).ok_or_else(|| ::wasmos_runtime_api::RuntimeError::msg(\"{name}: missing field `{wit}`\"))?;",
                wit = field.name
            )
            .unwrap();
            writeln!(
                out,
                "        let {fname} = <{ty}>::try_from({fname})?;",
                ty = self.emit_type_ref(&field.ty)?
            )
            .unwrap();
        }
        write!(out, "        Ok({name} {{").unwrap();
        for field in &r.fields {
            write!(out, " {},", rust_ident(&field.name)).unwrap();
        }
        writeln!(out, " }})").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();

        // From<T> for Value
        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::From<{name}> for ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(
            out,
            "    fn from(t: {name}) -> ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(
            out,
            "        ::wasmos_runtime_api::Value::Record(vec!["
        )
        .unwrap();
        for field in &r.fields {
            let fname = rust_ident(&field.name);
            writeln!(
                out,
                "            (\"{wit}\".to_string(), <::wasmos_runtime_api::Value>::from(t.{fname})),",
                wit = field.name
            )
            .unwrap();
        }
        writeln!(out, "        ])").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();

        Ok(())
    }

    fn emit_variant(&self, name: &str, v: &Variant, out: &mut String) -> Result<()> {
        writeln!(out, "#[derive(Clone, Debug, PartialEq)]").unwrap();
        writeln!(out, "pub enum {name} {{").unwrap();
        for case in &v.cases {
            let cname = rust_type_name(&case.name);
            writeln!(out, "    /// WIT case `{}`", case.name).unwrap();
            match &case.ty {
                Some(ty) => {
                    let ty_str = self.emit_type_ref(ty)?;
                    writeln!(out, "    {cname}({ty_str}),").unwrap();
                }
                None => writeln!(out, "    {cname},").unwrap(),
            }
        }
        writeln!(out, "}}").unwrap();

        // Roundtrip impls — variant is more involved. Simple
        // emission today; Slice 2 refines the pattern once
        // real WIT surfaces stress-test it.
        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::TryFrom<::wasmos_runtime_api::Value> for {name} {{"
        )
        .unwrap();
        writeln!(
            out,
            "    type Error = ::wasmos_runtime_api::RuntimeError;"
        )
        .unwrap();
        writeln!(
            out,
            "    fn try_from(v: ::wasmos_runtime_api::Value) -> ::core::result::Result<Self, Self::Error> {{"
        )
        .unwrap();
        writeln!(
            out,
            "        let (disc, payload) = match v {{ ::wasmos_runtime_api::Value::Variant {{ discriminant, payload }} => (discriminant, payload), other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{name}: expected Value::Variant, got {{other:?}}\"))) }};"
        )
        .unwrap();
        writeln!(out, "        Ok(match disc.as_str() {{").unwrap();
        for case in &v.cases {
            let cname = rust_type_name(&case.name);
            match &case.ty {
                Some(ty) => {
                    let ty_str = self.emit_type_ref(ty)?;
                    writeln!(
                        out,
                        "            \"{}\" => {{",
                        case.name
                    )
                    .unwrap();
                    writeln!(
                        out,
                        "                let inner = payload.ok_or_else(|| ::wasmos_runtime_api::RuntimeError::msg(\"{name}::{cname}: missing payload\"))?;"
                    )
                    .unwrap();
                    writeln!(
                        out,
                        "                {name}::{cname}(<{ty_str}>::try_from(*inner)?)"
                    )
                    .unwrap();
                    writeln!(out, "            }},").unwrap();
                }
                None => {
                    writeln!(
                        out,
                        "            \"{}\" => {name}::{cname},",
                        case.name
                    )
                    .unwrap();
                }
            }
        }
        writeln!(
            out,
            "            other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{name}: unknown variant `{{other}}`\")))"
        )
        .unwrap();
        writeln!(out, "        }})").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();

        // From<T> for Value.
        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::From<{name}> for ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(
            out,
            "    fn from(t: {name}) -> ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(out, "        match t {{").unwrap();
        for case in &v.cases {
            let cname = rust_type_name(&case.name);
            match &case.ty {
                Some(_) => {
                    writeln!(
                        out,
                        "            {name}::{cname}(inner) => ::wasmos_runtime_api::Value::Variant {{ discriminant: \"{wit}\".to_string(), payload: Some(Box::new(inner.into())) }},",
                        wit = case.name
                    )
                    .unwrap();
                }
                None => {
                    writeln!(
                        out,
                        "            {name}::{cname} => ::wasmos_runtime_api::Value::Variant {{ discriminant: \"{wit}\".to_string(), payload: None }},",
                        wit = case.name
                    )
                    .unwrap();
                }
            }
        }
        writeln!(out, "        }}").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();

        Ok(())
    }

    fn emit_enum(&self, name: &str, e: &Enum, out: &mut String) -> Result<()> {
        writeln!(out, "#[derive(Clone, Copy, Debug, PartialEq, Eq)]").unwrap();
        writeln!(out, "pub enum {name} {{").unwrap();
        for case in &e.cases {
            let cname = rust_type_name(&case.name);
            writeln!(out, "    /// WIT case `{}`", case.name).unwrap();
            writeln!(out, "    {cname},").unwrap();
        }
        writeln!(out, "}}").unwrap();

        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::TryFrom<::wasmos_runtime_api::Value> for {name} {{"
        )
        .unwrap();
        writeln!(
            out,
            "    type Error = ::wasmos_runtime_api::RuntimeError;"
        )
        .unwrap();
        writeln!(
            out,
            "    fn try_from(v: ::wasmos_runtime_api::Value) -> ::core::result::Result<Self, Self::Error> {{"
        )
        .unwrap();
        writeln!(
            out,
            "        let label = match v {{ ::wasmos_runtime_api::Value::Enum(l) => l, other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{name}: expected Value::Enum, got {{other:?}}\"))) }};"
        )
        .unwrap();
        writeln!(out, "        Ok(match label.as_str() {{").unwrap();
        for case in &e.cases {
            let cname = rust_type_name(&case.name);
            writeln!(out, "            \"{wit}\" => {name}::{cname},", wit = case.name).unwrap();
        }
        writeln!(
            out,
            "            other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{name}: unknown enum label `{{other}}`\")))"
        )
        .unwrap();
        writeln!(out, "        }})").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();

        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::From<{name}> for ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(
            out,
            "    fn from(t: {name}) -> ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(out, "        match t {{").unwrap();
        for case in &e.cases {
            let cname = rust_type_name(&case.name);
            writeln!(
                out,
                "            {name}::{cname} => ::wasmos_runtime_api::Value::Enum(\"{wit}\".to_string()),",
                wit = case.name
            )
            .unwrap();
        }
        writeln!(out, "        }}").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();
        Ok(())
    }

    fn emit_flags(&self, name: &str, f: &Flags, out: &mut String) -> Result<()> {
        // Slice 1: minimal — emit a struct with one bool field
        // per flag. Slice 2+ can adopt a real bitset repr when
        // a workload asks for one.
        writeln!(out, "#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]").unwrap();
        writeln!(out, "pub struct {name} {{").unwrap();
        for flag in &f.flags {
            let fname = rust_ident(&flag.name);
            writeln!(out, "    /// WIT flag `{}`", flag.name).unwrap();
            writeln!(out, "    pub {fname}: bool,").unwrap();
        }
        writeln!(out, "}}").unwrap();

        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::TryFrom<::wasmos_runtime_api::Value> for {name} {{"
        )
        .unwrap();
        writeln!(
            out,
            "    type Error = ::wasmos_runtime_api::RuntimeError;"
        )
        .unwrap();
        writeln!(
            out,
            "    fn try_from(v: ::wasmos_runtime_api::Value) -> ::core::result::Result<Self, Self::Error> {{"
        )
        .unwrap();
        writeln!(
            out,
            "        let labels = match v {{ ::wasmos_runtime_api::Value::Flags(l) => l, other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{name}: expected Value::Flags, got {{other:?}}\"))) }};"
        )
        .unwrap();
        writeln!(out, "        let mut out = {name}::default();").unwrap();
        writeln!(out, "        for label in labels {{").unwrap();
        writeln!(out, "            match label.as_str() {{").unwrap();
        for flag in &f.flags {
            let fname = rust_ident(&flag.name);
            writeln!(
                out,
                "                \"{wit}\" => out.{fname} = true,",
                wit = flag.name
            )
            .unwrap();
        }
        writeln!(
            out,
            "                other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"{name}: unknown flag `{{other}}`\")))"
        )
        .unwrap();
        writeln!(out, "            }}").unwrap();
        writeln!(out, "        }}").unwrap();
        writeln!(out, "        Ok(out)").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();

        writeln!(out).unwrap();
        writeln!(
            out,
            "impl ::core::convert::From<{name}> for ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(
            out,
            "    fn from(t: {name}) -> ::wasmos_runtime_api::Value {{"
        )
        .unwrap();
        writeln!(out, "        let mut out = ::std::vec::Vec::new();").unwrap();
        for flag in &f.flags {
            let fname = rust_ident(&flag.name);
            writeln!(
                out,
                "        if t.{fname} {{ out.push(\"{wit}\".to_string()); }}",
                wit = flag.name
            )
            .unwrap();
        }
        writeln!(out, "        ::wasmos_runtime_api::Value::Flags(out)").unwrap();
        writeln!(out, "    }}").unwrap();
        writeln!(out, "}}").unwrap();
        Ok(())
    }

    /// Slice 3k (2026-09-29) — does `ty` reference a
    /// `resource X` anywhere in its shape (directly, wrapped
    /// in Result/Option/List/Tuple, or inside a record/
    /// variant field)?  Used by the imports-side dispatcher
    /// to decide whether the return-value lowering needs
    /// the recursive resource-aware walk
    /// (`emit_value_lower_expr`) or the fast
    /// `Value::from(ret)` path.
    fn ty_contains_resource(&self, ty: &Type) -> Result<bool> {
        let id = match ty {
            Type::Id(id) => *id,
            _ => return Ok(false),
        };
        self.type_id_contains_resource(id, &mut BTreeSet::new())
    }

    fn type_id_contains_resource(
        &self,
        id: TypeId,
        seen: &mut BTreeSet<TypeId>,
    ) -> Result<bool> {
        if !seen.insert(id) {
            return Ok(false);
        }
        let def = &self.resolve.types[id];
        match &def.kind {
            TypeDefKind::Handle(_) => Ok(true),
            TypeDefKind::Resource => Ok(true),
            TypeDefKind::Type(inner) => match inner {
                Type::Id(child) => self.type_id_contains_resource(*child, seen),
                _ => Ok(false),
            },
            TypeDefKind::List(inner) | TypeDefKind::Option(inner) => match inner {
                Type::Id(child) => self.type_id_contains_resource(*child, seen),
                _ => Ok(false),
            },
            TypeDefKind::Result(r) => {
                if let Some(Type::Id(ok)) = &r.ok {
                    if self.type_id_contains_resource(*ok, seen)? {
                        return Ok(true);
                    }
                }
                if let Some(Type::Id(err)) = &r.err {
                    if self.type_id_contains_resource(*err, seen)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            TypeDefKind::Tuple(t) => {
                for ty in &t.types {
                    if let Type::Id(child) = ty {
                        if self.type_id_contains_resource(*child, seen)? {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            TypeDefKind::Record(r) => {
                for f in &r.fields {
                    if let Type::Id(child) = f.ty {
                        if self.type_id_contains_resource(child, seen)? {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            TypeDefKind::Variant(v) => {
                for c in &v.cases {
                    if let Some(Type::Id(child)) = &c.ty {
                        if self.type_id_contains_resource(*child, seen)? {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    /// Slice 3k (2026-09-29) — emit a Rust expression that
    /// lowers `expr: <rust type of ty>` to a `Value`, using
    /// `_ctx.new_host_resource(...)` for any `Resource<T>`
    /// so host-minted handles register properly with the
    /// adapter's per-instance store. `iface_canonical` is
    /// the WIT-canonical interface name inserted into the
    /// resource-registration call.
    ///
    /// For return types that DON'T contain a resource,
    /// callers should use the fast `<Value>::from(expr)`
    /// path — check via `ty_contains_resource` first.
    fn emit_value_lower_expr(
        &self,
        expr: &str,
        ty: &Type,
        iface_canonical: &str,
    ) -> Result<String> {
        // Non-Id (primitive) types have no resources — safe
        // fast-path.
        let id = match ty {
            Type::Id(id) => *id,
            _ => {
                return Ok(format!(
                    "<::wasmos_runtime_api::Value>::from({expr})"
                ));
            }
        };
        let def = &self.resolve.types[id];
        match &def.kind {
            TypeDefKind::Handle(handle) => {
                let target = match handle {
                    wit_parser::Handle::Own(t) => t,
                    wit_parser::Handle::Borrow(t) => t,
                };
                let target_def = &self.resolve.types[*target];
                let target_wit_name = target_def
                    .name
                    .as_deref()
                    .ok_or_else(|| anyhow!("resource handle target has no name"))?;
                Ok(format!(
                    "_ctx.new_host_resource(\"{iface_canonical}\", \"{target_wit_name}\", ({expr}).handle())?"
                ))
            }
            TypeDefKind::Type(Type::Id(inner)) => {
                let inner_ty = Type::Id(*inner);
                self.emit_value_lower_expr(expr, &inner_ty, iface_canonical)
            }
            TypeDefKind::Result(r) => {
                let ok_lowering = match &r.ok {
                    Some(t) => self.emit_value_lower_expr("__v", t, iface_canonical)?,
                    None => "::wasmos_runtime_api::Value::Unit".to_string(),
                };
                let err_lowering = match &r.err {
                    Some(t) => self.emit_value_lower_expr("__v", t, iface_canonical)?,
                    None => "::wasmos_runtime_api::Value::Unit".to_string(),
                };
                let ok_arm = match &r.ok {
                    Some(_) => format!(
                        "Ok(__v) => ::wasmos_runtime_api::Value::Result(Ok(Some(Box::new({ok_lowering}))))"
                    ),
                    None => "Ok(()) => ::wasmos_runtime_api::Value::Result(Ok(None))".to_string(),
                };
                let err_arm = match &r.err {
                    Some(_) => format!(
                        "Err(__v) => ::wasmos_runtime_api::Value::Result(Err(Some(Box::new({err_lowering}))))"
                    ),
                    None => "Err(()) => ::wasmos_runtime_api::Value::Result(Err(None))".to_string(),
                };
                Ok(format!("(match ({expr}) {{ {ok_arm}, {err_arm} }})"))
            }
            TypeDefKind::Option(inner) => {
                let inner_lowering =
                    self.emit_value_lower_expr("__v", inner, iface_canonical)?;
                Ok(format!(
                    "(match ({expr}) {{ Some(__v) => ::wasmos_runtime_api::Value::Option(Some(Box::new({inner_lowering}))), None => ::wasmos_runtime_api::Value::Option(None) }})"
                ))
            }
            TypeDefKind::List(inner) => {
                let inner_lowering =
                    self.emit_value_lower_expr("__v", inner, iface_canonical)?;
                Ok(format!(
                    "::wasmos_runtime_api::Value::List(({expr}).into_iter().map(|__v| ::core::result::Result::<_, ::wasmos_runtime_api::RuntimeError>::Ok({inner_lowering})).collect::<::core::result::Result<::std::vec::Vec<_>, _>>()?)"
                ))
            }
            TypeDefKind::Tuple(t) => {
                let mut arms = Vec::new();
                for (i, ty) in t.types.iter().enumerate() {
                    let name = format!("__v{i}");
                    let lower = self.emit_value_lower_expr(&name, ty, iface_canonical)?;
                    arms.push((name, lower));
                }
                let names: Vec<&str> = arms.iter().map(|(n, _)| n.as_str()).collect();
                let lowers: Vec<&str> = arms.iter().map(|(_, l)| l.as_str()).collect();
                Ok(format!(
                    "{{ let ({}) = ({expr}); ::wasmos_runtime_api::Value::Tuple(vec![{}]) }}",
                    names.join(", "),
                    lowers.join(", ")
                ))
            }
            TypeDefKind::Record(r) => {
                // Slice 3m (2026-09-29) — records with resource-
                // typed fields. Destructure the record and lower
                // each field independently; resource-typed fields
                // route through `_ctx.new_host_resource`.
                let mut field_lowers: Vec<String> = Vec::new();
                for f in &r.fields {
                    let f_ident = rust_ident(&f.name);
                    let f_expr = format!("__rec.{f_ident}");
                    let f_lower = self.emit_value_lower_expr(&f_expr, &f.ty, iface_canonical)?;
                    field_lowers.push(format!("(\"{}\".to_string(), {f_lower})", f.name));
                }
                Ok(format!(
                    "{{ let __rec = {expr}; ::wasmos_runtime_api::Value::Record(vec![{}]) }}",
                    field_lowers.join(", ")
                ))
            }
            TypeDefKind::Variant(v) => {
                let variant_pascal = self.rust_name_for(id)?;
                let mut arms: Vec<String> = Vec::new();
                for c in &v.cases {
                    let case_pascal = rust_type_name(&c.name);
                    if let Some(inner_ty) = &c.ty {
                        let inner_lower =
                            self.emit_value_lower_expr("__inner", inner_ty, iface_canonical)?;
                        arms.push(format!(
                            "{variant_pascal}::{case_pascal}(__inner) => ::wasmos_runtime_api::Value::Variant {{ discriminant: \"{}\".to_string(), payload: Some(Box::new({inner_lower})) }}",
                            c.name
                        ));
                    } else {
                        arms.push(format!(
                            "{variant_pascal}::{case_pascal} => ::wasmos_runtime_api::Value::Variant {{ discriminant: \"{}\".to_string(), payload: None }}",
                            c.name
                        ));
                    }
                }
                Ok(format!(
                    "(match ({expr}) {{ {} }})",
                    arms.join(", ")
                ))
            }
            // Non-resource-touching leaf types (enums, flags,
            // records/variants without resources) fall through
            // to the fast Value::from path — ty_contains_resource
            // upstream already gates the whole walker so this
            // arm only ever fires when the emitter's is-resource
            // check has a false-negative bug, in which case the
            // adapter's error will surface it.
            _ => Ok(format!("<::wasmos_runtime_api::Value>::from({expr})")),
        }
    }

    /// Slice 3l (2026-09-29) — the args-side mirror of
    /// [`Self::emit_value_lower_expr`]. Emit a Rust expression
    /// that consumes `expr: Value` and produces the caller's
    /// Rust type, using `_ctx.resource_rep(&val)` at every
    /// `Resource<T>` position so consumer state keyed by the
    /// constructor's `rep` (not wasmtime's per-lift handle_id)
    /// resolves correctly.
    ///
    /// The `expr` is the Rust source of an expression producing
    /// a `Value` by value — the walker consumes it. `iface_canonical`
    /// is only informational here (rep-recovery doesn't need
    /// the interface name; kept for symmetry with the lower
    /// walker).
    fn emit_value_lift_expr(
        &self,
        expr: &str,
        ty: &Type,
    ) -> Result<String> {
        // Non-Id (primitive) types have no resources — fast path.
        let id = match ty {
            Type::Id(id) => *id,
            _ => {
                let rust_ty = self.emit_type_ref(ty)?;
                return Ok(format!("<{rust_ty}>::try_from({expr})?"));
            }
        };
        let def = &self.resolve.types[id];
        match &def.kind {
            TypeDefKind::Handle(handle) => {
                let target = match handle {
                    wit_parser::Handle::Own(t) => t,
                    wit_parser::Handle::Borrow(t) => t,
                };
                let target_pascal = self.rust_name_for(*target)?;
                // Own vs Borrow: consumer's Resource<T> carries
                // an `owned` bit; we route both through
                // resource_rep because rep lookup is the same,
                // and hand back a borrow-shaped Resource
                // (owned=false). Consumers that need to know
                // ownership on the wire would extend this seam
                // in a follow-on.
                Ok(format!(
                    "{{ let __v_val = {expr}; ::wasmos_runtime_api::Resource::<{target_pascal}>::from_raw(_ctx.resource_rep(&__v_val)?, false) }}"
                ))
            }
            TypeDefKind::Type(Type::Id(inner)) => {
                let inner_ty = Type::Id(*inner);
                self.emit_value_lift_expr(expr, &inner_ty)
            }
            TypeDefKind::Result(r) => {
                let ok_lift = match &r.ok {
                    Some(t) => self.emit_value_lift_expr("*__v", t)?,
                    None => "()".to_string(),
                };
                let err_lift = match &r.err {
                    Some(t) => self.emit_value_lift_expr("*__v", t)?,
                    None => "()".to_string(),
                };
                let ok_arm = match &r.ok {
                    Some(_) => format!("::wasmos_runtime_api::Value::Result(Ok(Some(__v))) => Ok({ok_lift})"),
                    None => "::wasmos_runtime_api::Value::Result(Ok(None)) => Ok(())".to_string(),
                };
                let err_arm = match &r.err {
                    Some(_) => format!("::wasmos_runtime_api::Value::Result(Err(Some(__v))) => Err({err_lift})"),
                    None => "::wasmos_runtime_api::Value::Result(Err(None)) => Err(())".to_string(),
                };
                Ok(format!(
                    "(match ({expr}) {{ {ok_arm}, {err_arm}, __other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"expected Value::Result, got {{__other:?}}\"))) }})"
                ))
            }
            TypeDefKind::Option(inner) => {
                let inner_lift = self.emit_value_lift_expr("*__v", inner)?;
                Ok(format!(
                    "(match ({expr}) {{ ::wasmos_runtime_api::Value::Option(Some(__v)) => Some({inner_lift}), ::wasmos_runtime_api::Value::Option(None) => None, __other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"expected Value::Option, got {{__other:?}}\"))) }})"
                ))
            }
            TypeDefKind::List(inner) => {
                let inner_lift = self.emit_value_lift_expr("__v", inner)?;
                Ok(format!(
                    "(match ({expr}) {{ ::wasmos_runtime_api::Value::List(__items) => __items.into_iter().map(|__v| ::core::result::Result::<_, ::wasmos_runtime_api::RuntimeError>::Ok({inner_lift})).collect::<::core::result::Result<::std::vec::Vec<_>, _>>()?, __other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"expected Value::List, got {{__other:?}}\"))) }})"
                ))
            }
            TypeDefKind::Tuple(t) => {
                let mut lifts = Vec::new();
                for (i, ty) in t.types.iter().enumerate() {
                    let iter_name = format!("__it{i}");
                    let iter_pop = format!("{iter_name}.next().unwrap()");
                    let lift = self.emit_value_lift_expr(&iter_pop, ty)?;
                    lifts.push(lift);
                }
                // Bind the iterator once, then pop items in order.
                let iter_binds: Vec<String> = (0..t.types.len())
                    .map(|i| format!("let mut __it{i} = __items.iter_mut().skip({i}); let _ = __it{i}.next();"))
                    .collect();
                let _ = iter_binds; // unused - simplify
                let idx_lifts: Vec<String> = t.types
                    .iter()
                    .enumerate()
                    .map(|(i, ty)| -> Result<String> {
                        let expr_i = format!("__items.remove(0)");
                        let _ = i;
                        self.emit_value_lift_expr(&expr_i, ty)
                    })
                    .collect::<Result<_>>()?;
                Ok(format!(
                    "(match ({expr}) {{ ::wasmos_runtime_api::Value::Tuple(mut __items) => {{ if __items.len() != {} {{ return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"expected Value::Tuple of arity {}, got {{}}\", __items.len()))); }} ({}) }}, __other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"expected Value::Tuple, got {{__other:?}}\"))) }})",
                    t.types.len(),
                    t.types.len(),
                    idx_lifts.join(", "),
                ))
            }
            TypeDefKind::Record(r) => {
                // Slice 3m (2026-09-29) — records with resource
                // fields. Extract Value::Record, look up each
                // field by name, lift recursively.
                let record_pascal = self.rust_name_for(id)?;
                let mut field_lifts: Vec<String> = Vec::new();
                for f in &r.fields {
                    let f_ident = rust_ident(&f.name);
                    let f_name = &f.name;
                    let lookup = format!(
                        "__fields.iter().find(|(k, _)| k == \"{f_name}\").map(|(_, v)| v.clone()).ok_or_else(|| ::wasmos_runtime_api::RuntimeError::msg(\"missing field `{f_name}`\"))?"
                    );
                    let f_lift = self.emit_value_lift_expr(&lookup, &f.ty)?;
                    field_lifts.push(format!("{f_ident}: {f_lift}"));
                }
                Ok(format!(
                    "{{ let __fields = match ({expr}) {{ ::wasmos_runtime_api::Value::Record(f) => f, __other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"expected Value::Record, got {{__other:?}}\"))) }}; {record_pascal} {{ {} }} }}",
                    field_lifts.join(", ")
                ))
            }
            TypeDefKind::Variant(v) => {
                let variant_pascal = self.rust_name_for(id)?;
                let mut arms: Vec<String> = Vec::new();
                for c in &v.cases {
                    let case_pascal = rust_type_name(&c.name);
                    if let Some(inner_ty) = &c.ty {
                        let inner_lift = self.emit_value_lift_expr(
                            &format!("*__payload.ok_or_else(|| ::wasmos_runtime_api::RuntimeError::msg(\"case `{}` missing payload\"))?", c.name),
                            inner_ty,
                        )?;
                        arms.push(format!(
                            "\"{}\" => {variant_pascal}::{case_pascal}({inner_lift})",
                            c.name
                        ));
                    } else {
                        arms.push(format!(
                            "\"{}\" => {{ let _ = __payload; {variant_pascal}::{case_pascal} }}",
                            c.name
                        ));
                    }
                }
                Ok(format!(
                    "{{ let (__disc, __payload) = match ({expr}) {{ ::wasmos_runtime_api::Value::Variant {{ discriminant, payload }} => (discriminant, payload), __other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"expected Value::Variant, got {{__other:?}}\"))) }}; match __disc.as_str() {{ {}, __other => return Err(::wasmos_runtime_api::RuntimeError::msg(format!(\"unknown variant case `{{__other}}`\"))) }} }}",
                    arms.join(", ")
                ))
            }
            // Non-resource-touching leaf types fall through to the
            // fast TryFrom<Value> path — ty_contains_resource
            // upstream already gates the whole walker.
            _ => {
                let rust_ty = self.emit_type_ref(&Type::Id(id))?;
                Ok(format!("<{rust_ty}>::try_from({expr})?"))
            }
        }
    }

    /// Emit a Rust type reference for a `Type`. Named types
    /// use their generated Rust name; anonymous types are
    /// composed inline.
    fn emit_type_ref(&self, ty: &Type) -> Result<String> {
        Ok(match ty {
            Type::Bool => "bool".to_string(),
            Type::U8 => "u8".to_string(),
            Type::U16 => "u16".to_string(),
            Type::U32 => "u32".to_string(),
            Type::U64 => "u64".to_string(),
            Type::S8 => "i8".to_string(),
            Type::S16 => "i16".to_string(),
            Type::S32 => "i32".to_string(),
            Type::S64 => "i64".to_string(),
            Type::F32 => "f32".to_string(),
            Type::F64 => "f64".to_string(),
            Type::Char => "char".to_string(),
            Type::String => "::std::string::String".to_string(),
            Type::Id(id) => {
                let def = &self.resolve.types[*id];
                match &def.kind {
                    // Handle types (own<T> / borrow<T>) inline
                    // to Resource<TargetName>.
                    TypeDefKind::Handle(handle) => {
                        let target = match handle {
                            wit_parser::Handle::Own(t) => t,
                            wit_parser::Handle::Borrow(t) => t,
                        };
                        format!(
                            "::wasmos_runtime_api::Resource<{}>",
                            self.rust_name_for(*target)?
                        )
                    }
                    _ => match &def.name {
                        Some(_) => self.rust_name_for(*id)?,
                        None => self.emit_type_def_body(&def.kind)?,
                    },
                }
            }
            _ => return Err(anyhow!("wasmos-bindgen Slice 1: unsupported Type: {:?}", ty)),
        })
    }

    fn emit_type_def_body(&self, kind: &TypeDefKind) -> Result<String> {
        Ok(match kind {
            TypeDefKind::List(inner) => {
                format!("::std::vec::Vec<{}>", self.emit_type_ref(inner)?)
            }
            TypeDefKind::Option(inner) => {
                format!("::core::option::Option<{}>", self.emit_type_ref(inner)?)
            }
            TypeDefKind::Result(r) => {
                let ok = match &r.ok {
                    Some(t) => self.emit_type_ref(t)?,
                    None => "()".to_string(),
                };
                let err = match &r.err {
                    Some(t) => self.emit_type_ref(t)?,
                    None => "()".to_string(),
                };
                format!("::core::result::Result<{ok}, {err}>")
            }
            TypeDefKind::Tuple(t) => {
                let parts: Vec<String> = t
                    .types
                    .iter()
                    .map(|ty| self.emit_type_ref(ty))
                    .collect::<Result<_>>()?;
                format!("({})", parts.join(", "))
            }
            other => {
                return Err(anyhow!(
                    "wasmos-bindgen Slice 1: unsupported inline TypeDefKind: {other:?}"
                ));
            }
        })
    }
}

// ---- Name-mangling helpers ---------------------------------

/// Convert a WIT identifier (kebab-case) to a Rust
/// PascalCase type name.
fn rust_type_name(wit: &str) -> String {
    let mut out = String::new();
    let mut upper = true;
    for c in wit.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Convert a WIT identifier (kebab-case) to a Rust
/// snake_case field / method name, guarding against Rust
/// keywords.
fn rust_ident(wit: &str) -> String {
    let snake: String = wit.replace('-', "_");
    if is_rust_keyword(&snake) {
        format!("{snake}_")
    } else {
        snake
    }
}

fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "break"
            | "const"
            | "continue"
            | "crate"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "async"
            | "await"
            | "dyn"
    )
}

// Silence a false-positive `unused_import` warning wit-parser
// triggers on some type namespaces we bring in above.
#[allow(dead_code)]
fn _unused_field_reference(f: &Field) {
    let _ = f.name.clone();
}

#[cfg(test)]
mod tests {
    use super::*;
    use wit_parser::Resolve;

    fn parse_wit(src: &str) -> (Resolve, WorldId) {
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str(std::path::Path::new("test.wit"), src)
            .expect("wit parses");
        // pick the first world in the pushed package
        let world = resolve
            .worlds
            .iter()
            .next()
            .expect("world present")
            .0;
        let _ = pkg;
        (resolve, world)
    }

    #[test]
    fn emit_empty_world() {
        let src = r#"
            package demo:empty@0.1.0;
            world w {}
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(out.contains("Emitted by wasmos-runtime-bindgen"));
    }

    #[test]
    fn emit_simple_record() {
        let src = r#"
            package demo:rec@0.1.0;
            interface iface {
                record point {
                    x: u32,
                    y: u32,
                }
            }
            world w {
                import iface;
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(out.contains("pub struct Point"), "got:\n{out}");
        assert!(out.contains("pub x: u32"));
        assert!(out.contains("pub y: u32"));
        assert!(
            out.contains("impl ::core::convert::TryFrom<::wasmos_runtime_api::Value> for Point"),
            "TryFrom missing:\n{out}"
        );
        assert!(
            out.contains("impl ::core::convert::From<Point> for ::wasmos_runtime_api::Value"),
            "From missing:\n{out}"
        );
    }

    #[test]
    fn emit_enum_and_variant() {
        let src = r#"
            package demo:etypes@0.1.0;
            interface iface {
                enum color { red, green, blue }
                variant maybe-num {
                    none,
                    some(u32),
                }
            }
            world w { import iface; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // enum
        assert!(out.contains("pub enum Color"), "Color enum missing:\n{out}");
        assert!(out.contains("    Red,"));
        assert!(out.contains("    Green,"));
        assert!(out.contains("    Blue,"));
        // variant
        assert!(
            out.contains("pub enum MaybeNum"),
            "MaybeNum variant missing:\n{out}"
        );
        assert!(out.contains("    None,"));
        assert!(out.contains("    Some(u32),"));
    }

    #[test]
    fn emit_flags() {
        let src = r#"
            package demo:flg@0.1.0;
            interface iface {
                flags perms { read, write, execute }
            }
            world w { import iface; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(out.contains("pub struct Perms"), "Perms struct missing:\n{out}");
        assert!(out.contains("pub read: bool"));
        assert!(out.contains("pub write: bool"));
        assert!(out.contains("pub execute: bool"));
    }

    #[test]
    fn rust_type_name_kebab_to_pascal() {
        assert_eq!(rust_type_name("hello-world"), "HelloWorld");
        assert_eq!(rust_type_name("http-request"), "HttpRequest");
        assert_eq!(rust_type_name("x"), "X");
    }

    // ---- Slice 2: host-import interface emission ----

    #[test]
    fn emit_host_import_trait_and_dispatcher() {
        let src = r#"
            package demo:greet@0.1.0;
            interface greet {
                hello: func(name: string) -> string;
            }
            world w { import greet; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // module path
        assert!(
            out.contains("pub mod demo"),
            "demo module missing:\n{out}"
        );
        assert!(
            out.contains("pub mod greet"),
            "greet inner module missing:\n{out}"
        );
        // canonical name
        assert!(
            out.contains(r#"pub const IFACE_NAME: &str = "demo:greet/greet@0.1.0""#),
            "IFACE_NAME missing:\n{out}"
        );
        // trait
        assert!(out.contains("pub trait Host:"), "Host trait missing");
        assert!(
            out.contains("async fn hello(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, name: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<::std::string::String>;"),
            "hello method signature missing:\n{out}"
        );
        // dispatcher
        assert!(
            out.contains("pub struct Dispatcher<T: Host>"),
            "Dispatcher struct missing"
        );
        assert!(
            out.contains("impl<T: Host> ::wasmos_runtime_api::HostCall for Dispatcher<T>"),
            "HostCall impl missing"
        );
        // registration function
        assert!(
            out.contains("pub fn add_to_host_imports<T: Host>"),
            "add_to_host_imports missing"
        );
    }

    // ---- Slice 3b: exported interfaces ----

    #[test]
    fn emit_exported_interface_accessor() {
        let src = r#"
            package demo:xrpc@0.1.0;
            interface rpc {
                greet: func(name: string) -> string;
                tick: func();
            }
            world w {
                export rpc;
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // Accessor method on the world struct.
        assert!(
            out.contains("pub fn demo_xrpc_rpc(&mut self) -> DemoXrpcRpc<'_>"),
            "Slice 3b: exported-interface accessor missing:\n{out}"
        );
        // Struct for the interface accessor.
        assert!(
            out.contains("pub struct DemoXrpcRpc<'a>"),
            "Slice 3b: DemoXrpcRpc struct missing"
        );
        // Typed methods on the interface accessor
        assert!(
            out.contains("pub async fn call_greet(&mut self, name: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<::std::string::String>"),
            "Slice 3b: call_greet method missing"
        );
        assert!(
            out.contains("pub async fn call_tick(&mut self) -> ::wasmos_runtime_api::RuntimeResult<()>"),
            "Slice 3b: call_tick method missing"
        );
        // Qualified export name (interface#method).
        assert!(
            out.contains(r#"self.instance.call_export("demo:xrpc/rpc@0.1.0#greet""#),
            "Slice 3b: qualified export name missing"
        );
    }

    // ---- Slice 3c: resource-method dispatch ----

    #[test]
    fn emit_resource_method_dispatch() {
        let src = r#"
            package demo:link@0.1.0;
            interface link-iface {
                resource link {
                    write: func(bytes: list<u8>) -> u32;
                    local-address: func() -> u64;
                    constructor(seed: u32);
                    make: static func() -> link;
                }
            }
            world w {
                export link-iface;
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // Method with self-resource-handle first arg.
        assert!(
            out.contains("pub async fn call_link_write(&mut self, handle: ::wasmos_runtime_api::Resource<Link>, bytes: ::std::vec::Vec<u8>) -> ::wasmos_runtime_api::RuntimeResult<u32>"),
            "Slice 3c: call_link_write missing:\n{out}"
        );
        // Method with no additional params (still gets the self-handle).
        assert!(
            out.contains("pub async fn call_link_local_address(&mut self, handle: ::wasmos_runtime_api::Resource<Link>) -> ::wasmos_runtime_api::RuntimeResult<u64>"),
            "Slice 3c: call_link_local_address missing"
        );
        // Constructor — returns Resource<Self>, no handle arg.
        assert!(
            out.contains("pub async fn call_link_new(&mut self, seed: u32) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Resource<Link>>"),
            "Slice 3c: call_link_new (constructor) missing"
        );
        // Static — no handle arg.
        assert!(
            out.contains("pub async fn call_link_make(&mut self) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Resource<Link>>"),
            "Slice 3c: call_link_make (static) missing"
        );
        // Wire-level export names include [method] / [static] /
        // [constructor] prefixes.
        assert!(
            out.contains(r#"call_export("demo:link/link-iface@0.1.0#[method]link.write""#),
            "Slice 3c: [method]link.write wire name missing"
        );
        assert!(
            out.contains(r#"call_export("demo:link/link-iface@0.1.0#[constructor]link""#),
            "Slice 3c: [constructor]link wire name missing"
        );
        assert!(
            out.contains(r#"call_export("demo:link/link-iface@0.1.0#[static]link.make""#),
            "Slice 3c: [static]link.make wire name missing"
        );

        // Regression: args-encoding must NOT reference the
        // wit-parser synthesized `self_` name; it's filtered
        // from the Rust signature and its role is played by
        // the explicit `handle:` arg.
        assert!(
            !out.contains("Value>::from(self_)"),
            "Slice 3c: args-encoding leaked wit-parser synthesized `self_`:\n{out}"
        );

        // Regression: doc comment must show the LOCAL method
        // name, not the wit-parser qualified `[method]link.write`
        // form (which would render as `[method]link.[method]link.write`).
        assert!(
            !out.contains("[method]link.[method]link"),
            "Slice 3c: doc comment double-prefixed the method name:\n{out}"
        );
    }

    // ---- Slice 3k: imports-side Resource returns in Result/Option/Static ----

    #[test]
    fn imports_side_result_of_resource_uses_new_host_resource() {
        // Regression for the "descriptor_open_at returns
        // Result<Resource<Descriptor>, ErrorCode>" case:
        // the direct Value::from(ret) path stubs store_id: 0
        // via impl<T> From<Resource<T>> for Value, which the
        // adapter then rejects. Dispatcher must recognise the
        // Resource<T> in the Ok arm and route through
        // ctx.new_host_resource so the fresh handle registers
        // with the adapter's per-instance store.
        let src = r#"
            package demo:res-in-result@0.1.0;
            interface fs {
                enum error-code { access, not-found }
                resource descriptor {
                    open-at: func(path: string) -> result<descriptor, error-code>;
                }
                make: func(kind: string) -> result<descriptor, error-code>;
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // The Method's dispatcher arm must call new_host_resource
        // inside the Ok branch, not fall back to Value::from(ret).
        assert!(
            out.contains(r#"new_host_resource("demo:res-in-result/fs@0.1.0", "descriptor""#),
            "Slice 3k: dispatcher did not call new_host_resource for Result<Resource<T>, E>:\n{out}"
        );
        // Non-Constructor path shouldn't fall back to Value::from(ret)
        // for either the method or the static.
        let dispatcher_arm_open_at =
            "\"[method]descriptor.open-at\" => {";
        if let Some(open_at_start) = out.find(dispatcher_arm_open_at) {
            let scope = &out[open_at_start..open_at_start + 2000];
            assert!(
                !scope.contains("<::wasmos_runtime_api::Value>::from(ret)"),
                "Slice 3k: [method]descriptor.open-at arm still uses Value::from(ret):\n{scope}"
            );
        }
        // Emitted code parses as valid Rust.
        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3k output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn imports_side_static_returning_resource_uses_new_host_resource() {
        // Static func returning bare Resource<T> — the m5p1
        // link.make shape. Must also route through
        // new_host_resource.
        let src = r#"
            package demo:static-res@0.1.0;
            interface fs {
                resource link {
                    make: static func() -> link;
                }
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(
            out.contains(r#"new_host_resource("demo:static-res/fs@0.1.0", "link""#),
            "Slice 3k: static returning Resource<T> did not use new_host_resource:\n{out}"
        );
        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3k static output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn imports_side_option_of_resource_uses_new_host_resource() {
        let src = r#"
            package demo:opt-res@0.1.0;
            interface fs {
                resource token;
                lookup: func(name: string) -> option<token>;
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(
            out.contains(r#"new_host_resource("demo:opt-res/fs@0.1.0", "token""#),
            "Slice 3k: Option<Resource<T>> did not use new_host_resource:\n{out}"
        );
        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3k option output invalid Rust:\n{e}\n{out}"));
    }

    // ---- Slice 3l: args-side resource-aware lifting ----

    #[test]
    fn imports_side_non_self_resource_arg_uses_resource_rep() {
        // Regression for `descriptor_link_at`-shaped methods
        // that take a second (non-self) Resource<T> arg. The
        // args-decoding loop used to emit
        // `<Resource<Descriptor>>::try_from(val)?` which
        // extracts the wasmtime-minted handle_id via
        // TryFrom<Value> for Resource<T>. Consumer state keyed
        // by the constructor's `rep` would look up the wrong
        // id.  Slice 3l routes non-self Resource<T> args through
        // `ctx.resource_rep(&val)` to recover the rep.
        let src = r#"
            package demo:non-self-res@0.1.0;
            interface fs {
                resource descriptor {
                    link-at: func(old-path: string, other: descriptor, new-path: string);
                }
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // Two Resource<Descriptor> arg positions in the
        // dispatcher for link-at:
        //   - the implicit self handle (Slice 3j's handle_rep)
        //   - the explicit `other` param (Slice 3l's rep lift)
        // Both must go through resource_rep, not try_from.
        assert!(
            out.contains("_ctx.resource_rep(&handle_val)?"),
            "Slice 3j: self-handle rep-recovery missing:\n{out}"
        );
        // `other` should NOT be decoded via <Resource<Descriptor>>::try_from —
        // that's the bug we're regressing against.
        let arm_start = out
            .find(r#""[method]descriptor.link-at" =>"#)
            .expect("expected link-at dispatcher arm");
        let arm_scope = &out[arm_start..arm_start.saturating_add(2000)];
        assert!(
            !arm_scope.contains("<::wasmos_runtime_api::Resource<Descriptor>>::try_from"),
            "Slice 3l: `other` arg still decodes via Resource::try_from (would miss rep):\n{arm_scope}"
        );
        // And it SHOULD contain a resource_rep call for the
        // `other` arg.
        assert!(
            arm_scope.matches("_ctx.resource_rep(").count() >= 2,
            "Slice 3l: link-at arm should have TWO resource_rep calls (self + other):\n{arm_scope}"
        );
        syn::parse_file(&out).unwrap_or_else(|e| panic!("Slice 3l output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn imports_side_result_of_resource_arg_uses_resource_rep() {
        // Freestanding function that takes `result<T, E>` where
        // the Ok side is a Resource<T>. The lift walker must
        // route through resource_rep for the Ok arm.
        let src = r#"
            package demo:res-arg-in-result@0.1.0;
            interface fs {
                resource token;
                consume-if-ok: func(r: result<token, string>);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // The decode for the `r` arg must contain resource_rep
        // (the Result's Ok arm holds a Resource<Token>).
        let arm_start = out
            .find(r#""consume-if-ok" =>"#)
            .expect("dispatcher arm for consume-if-ok missing");
        let end = (arm_start + 2000).min(out.len());
        let arm_scope = &out[arm_start..end];
        assert!(
            arm_scope.contains("_ctx.resource_rep(&"),
            "Slice 3l: Result<Resource<T>, E> arg lift missing resource_rep:\n{arm_scope}"
        );
        syn::parse_file(&out).unwrap_or_else(|e| panic!("Slice 3l Result arg invalid Rust:\n{e}\n{out}"));
    }

    // ---- Slice 3m: records + variants with resource-typed fields ----

    #[test]
    fn imports_side_record_with_resource_field_walks_recursively() {
        // A record with a resource-typed field appearing in both
        // arg and return position. Slice 3m walks the record and
        // routes the resource field through
        // `_ctx.resource_rep` on lift + `_ctx.new_host_resource`
        // on lower — without needing per-field context on the
        // standalone record's From/TryFrom impls.
        let src = r#"
            package demo:record-with-res@0.1.0;
            interface fs {
                resource handle-inner;
                record view {
                    label: string,
                    inner: handle-inner,
                }
                make: func(label: string, inner: handle-inner) -> view;
                consume: func(v: view);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // On the `make` return path (lower): the record walker
        // emits Value::Record(vec![... resource-field via
        // new_host_resource ...]).
        assert!(
            out.contains(r#"::wasmos_runtime_api::Value::Record(vec!["#),
            "Slice 3m: record lowering to Value::Record missing:\n{out}"
        );
        // On the `consume` arg path (lift): the record walker
        // emits `let __fields = match ...; View { inner: <lifted with resource_rep> ... }`.
        let consume_arm_start = out
            .find(r#""consume" =>"#)
            .expect("dispatcher arm for consume missing");
        let end = (consume_arm_start + 3000).min(out.len());
        let arm_scope = &out[consume_arm_start..end];
        assert!(
            arm_scope.contains("Value::Record(f)"),
            "Slice 3m: consume arg lift missing Value::Record destructure:\n{arm_scope}"
        );
        assert!(
            arm_scope.contains("_ctx.resource_rep(&"),
            "Slice 3m: consume arg lift missing resource_rep for inner field:\n{arm_scope}"
        );
        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3m record output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn imports_side_variant_with_resource_payload_walks_recursively() {
        // A variant with a resource-typed case payload.
        let src = r#"
            package demo:variant-with-res@0.1.0;
            interface fs {
                resource handle-inner;
                variant outcome {
                    ok(handle-inner),
                    denied(string),
                    pending,
                }
                make: func(label: string) -> outcome;
                consume: func(o: outcome);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // The variant lowering must produce
        // `Value::Variant { discriminant: "ok".to_string(),
        //   payload: Some(Box::new(_ctx.new_host_resource(...)?)) }`
        // for the Ok case.
        assert!(
            out.contains(r#"discriminant: "ok".to_string()"#),
            "Slice 3m: variant lowering missing discriminant `ok`:\n{out}"
        );
        // Consume arg path: match on Value::Variant, per-case
        // lifting, with resource_rep for the `ok` case.
        let consume_arm_start = out
            .find(r#""consume" =>"#)
            .expect("dispatcher arm for consume missing");
        let end = (consume_arm_start + 3000).min(out.len());
        let arm_scope = &out[consume_arm_start..end];
        assert!(
            arm_scope.contains("Value::Variant"),
            "Slice 3m: consume arg lift missing Value::Variant destructure:\n{arm_scope}"
        );
        assert!(
            arm_scope.contains("_ctx.resource_rep(&"),
            "Slice 3m: consume arg lift missing resource_rep for ok payload:\n{arm_scope}"
        );
        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3m variant output invalid Rust:\n{e}\n{out}"));
    }

    // ---- Slice 3n: deep-nested resource shapes ----

    #[test]
    fn deep_nested_result_of_record_of_resource_walks_correctly() {
        // Result<Record { field: Resource<T> }, E> — the
        // recursive walker must handle each level independently.
        // Return position gets the lower walker to descend
        // through Result → Record → Resource; args position
        // gets the lift walker.
        let src = r#"
            package demo:nested-res@0.1.0;
            interface fs {
                enum error-code { access, not-found }
                resource token;
                record capsule {
                    label: string,
                    inner: token,
                }
                open: func(name: string) -> result<capsule, error-code>;
                consume: func(r: result<capsule, error-code>);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");

        // The return-side lower walker for `open` — must
        // descend: Result → Ok arm → Record destructure →
        // resource field via new_host_resource.
        let open_arm = out
            .find(r#""open" =>"#)
            .expect("open dispatcher arm missing");
        let end = (open_arm + 4000).min(out.len());
        let open_scope = &out[open_arm..end];
        assert!(
            open_scope.contains("Value::Record(vec!["),
            "Slice 3n: nested Record lower missing:\n{open_scope}"
        );
        assert!(
            open_scope.contains("new_host_resource("),
            "Slice 3n: nested Resource lower missing:\n{open_scope}"
        );
        assert!(
            open_scope.contains("Value::Result(Ok(Some(Box::new("),
            "Slice 3n: outer Result lower missing:\n{open_scope}"
        );

        // The arg-side lift walker for `consume` — must
        // descend: Value::Result → Ok payload → Value::Record
        // destructure → resource field via resource_rep.
        let consume_arm = out
            .find(r#""consume" =>"#)
            .expect("consume dispatcher arm missing");
        let end = (consume_arm + 4000).min(out.len());
        let consume_scope = &out[consume_arm..end];
        assert!(
            consume_scope.contains("Value::Result(Ok(Some("),
            "Slice 3n: outer Result lift missing:\n{consume_scope}"
        );
        assert!(
            consume_scope.contains("Value::Record(f)"),
            "Slice 3n: nested Record lift missing:\n{consume_scope}"
        );
        assert!(
            consume_scope.contains("_ctx.resource_rep(&"),
            "Slice 3n: nested resource_rep lift missing:\n{consume_scope}"
        );

        // Emitted code parses as valid Rust — verifies the
        // inline expressions don't blow up their surrounding
        // syntax at scale.
        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3n nested output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn deep_nested_list_of_record_of_resource_walks_correctly() {
        // list<record { r: resource-t }> — the walker must
        // descend into the list, per-element into the record,
        // per-field into the resource.
        let src = r#"
            package demo:list-of-res@0.1.0;
            interface fs {
                resource item;
                record entry {
                    name: string,
                    handle: item,
                }
                list-all: func() -> list<entry>;
                take-all: func(entries: list<entry>);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");

        let list_all = out
            .find(r#""list-all" =>"#)
            .expect("list-all dispatcher arm missing");
        let end = (list_all + 4000).min(out.len());
        let scope = &out[list_all..end];
        assert!(
            scope.contains("Value::List(") && scope.contains("Value::Record(vec![")
                && scope.contains("new_host_resource("),
            "Slice 3n: list<record<resource>> lower missing pieces:\n{scope}"
        );

        let take_all = out
            .find(r#""take-all" =>"#)
            .expect("take-all dispatcher arm missing");
        let end = (take_all + 4000).min(out.len());
        let scope = &out[take_all..end];
        assert!(
            scope.contains("Value::List(__items)") && scope.contains("Value::Record(f)")
                && scope.contains("_ctx.resource_rep(&"),
            "Slice 3n: list<record<resource>> lift missing pieces:\n{scope}"
        );

        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3n list output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn deep_nested_variant_of_record_of_resource_walks_correctly() {
        // variant with a case whose payload is a record
        // containing a resource. Another combined shape the
        // walker must not lose track of.
        let src = r#"
            package demo:variant-of-rec@0.1.0;
            interface fs {
                resource ticket;
                record inner {
                    id: u32,
                    t: ticket,
                }
                variant outcome {
                    granted(inner),
                    denied(string),
                }
                make: func() -> outcome;
                consume: func(o: outcome);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");

        // Lower path: variant → Some(Box::new(record → new_host_resource))
        let make = out
            .find(r#""make" =>"#)
            .expect("make arm missing");
        let end = (make + 5000).min(out.len());
        let scope = &out[make..end];
        assert!(
            scope.contains(r#"discriminant: "granted".to_string()"#),
            "Slice 3n: variant lower missing granted case:\n{scope}"
        );
        assert!(
            scope.contains("Value::Record(vec![") && scope.contains("new_host_resource("),
            "Slice 3n: variant→record→resource lower chain missing:\n{scope}"
        );

        // Lift path: Value::Variant → payload unwrap → Value::Record → resource_rep
        let consume = out
            .find(r#""consume" =>"#)
            .expect("consume arm missing");
        let end = (consume + 5000).min(out.len());
        let scope = &out[consume..end];
        assert!(
            scope.contains("Value::Variant") && scope.contains("Value::Record(f)")
                && scope.contains("_ctx.resource_rep(&"),
            "Slice 3n: variant→record→resource lift chain missing:\n{scope}"
        );

        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3n variant-of-record output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn type_alias_chain_to_resource_walks_correctly() {
        // A named type alias chain that ends in a resource
        // handle. The walker must follow Type(Type::Id(...))
        // through each hop.
        let src = r#"
            package demo:alias-chain@0.1.0;
            interface fs {
                resource conn;
                type alias-a = conn;
                type alias-b = alias-a;
                make: func() -> alias-b;
                consume: func(x: alias-b);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // Return side (lower): new_host_resource fires for
        // the underlying conn regardless of alias depth.
        let make = out
            .find(r#""make" =>"#)
            .expect("make arm missing");
        let end = (make + 3000).min(out.len());
        let scope = &out[make..end];
        assert!(
            scope.contains("new_host_resource("),
            "Slice 3n: alias-chain lower missing new_host_resource:\n{scope}"
        );
        // Arg side (lift): resource_rep fires for the
        // aliased resource.
        let consume = out
            .find(r#""consume" =>"#)
            .expect("consume arm missing");
        let end = (consume + 3000).min(out.len());
        let scope = &out[consume..end];
        assert!(
            scope.contains("_ctx.resource_rep(&"),
            "Slice 3n: alias-chain lift missing resource_rep:\n{scope}"
        );
        syn::parse_file(&out)
            .unwrap_or_else(|e| panic!("Slice 3n alias-chain output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn maximally_nested_resource_shape_walks_correctly() {
        // 4-level nesting: option<list<result<record<resource>, error>>>.
        // Proves the recursive walker doesn't lose its footing at
        // depth. Both lift and lower emitted code must parse as
        // valid Rust — the real robustness check.
        let src = r#"
            package demo:maxnest@0.1.0;
            interface fs {
                resource item;
                enum err { boom }
                record wrap {
                    payload: item,
                }
                fetch: func() -> option<list<result<wrap, err>>>;
                store: func(v: option<list<result<wrap, err>>>);
            }
            world w { import fs; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");

        // Verify every level of the lower chain emerges in the
        // fetch dispatcher arm.
        let fetch = out
            .find(r#""fetch" =>"#)
            .expect("fetch arm missing");
        let end = (fetch + 6000).min(out.len());
        let scope = &out[fetch..end];
        for needle in &[
            "Value::Option(",
            "Value::List(",
            "Value::Result(",
            "Value::Record(vec![",
            "new_host_resource(",
        ] {
            assert!(
                scope.contains(needle),
                "Slice 3n maxnest lower missing {needle}:\n{scope}"
            );
        }

        // And every level of the lift chain in store.
        let store = out
            .find(r#""store" =>"#)
            .expect("store arm missing");
        let end = (store + 6000).min(out.len());
        let scope = &out[store..end];
        for needle in &[
            "Value::Option(Some(",
            "Value::List(__items)",
            "Value::Result(Ok(Some(",
            "Value::Record(f)",
            "_ctx.resource_rep(&",
        ] {
            assert!(
                scope.contains(needle),
                "Slice 3n maxnest lift missing {needle}:\n{scope}"
            );
        }

        syn::parse_file(&out).unwrap_or_else(|e| {
            panic!("Slice 3n maxnest output invalid Rust:\n{e}\n{out}")
        });
    }

    // ---- Slice 3d: imports-side resource-method dispatch ----

    #[test]
    fn emit_import_resource_method_trait_and_dispatcher() {
        // Regression against the session-component m5p4 case:
        // WIT imports an interface whose resource has methods.
        // The trait must have `async fn <res>_<method>(_ctx, handle,
        // ...)` — NOT `async fn [method]<res>.<method>(...)` (which
        // is invalid Rust) — and the dispatcher must decode
        // Resource<T> from the first Value and dispatch on the
        // WIT-canonical `[method]<res>.<method>` wire name.
        let src = r#"
            package demo:imp-res@0.1.0;
            interface transport {
                resource conn {
                    write: func(bytes: list<u8>) -> u32;
                    peer-addr: func() -> string;
                    constructor(dst: string);
                    open: static func(dst: string) -> conn;
                }
            }
            world w {
                import transport;
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");

        // Trait method spellings — no `[method]conn.` in identifiers.
        assert!(
            out.contains("async fn conn_write(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, handle: ::wasmos_runtime_api::Resource<Conn>, bytes: ::std::vec::Vec<u8>) -> ::wasmos_runtime_api::RuntimeResult<u32>"),
            "Slice 3d: trait method conn_write missing:\n{out}"
        );
        assert!(
            out.contains("async fn conn_peer_addr(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, handle: ::wasmos_runtime_api::Resource<Conn>) -> ::wasmos_runtime_api::RuntimeResult<::std::string::String>"),
            "Slice 3d: trait method conn_peer_addr missing:\n{out}"
        );
        assert!(
            out.contains("async fn conn_new(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, dst: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Resource<Conn>>"),
            "Slice 3d: trait method conn_new missing:\n{out}"
        );
        assert!(
            out.contains("async fn conn_open(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, dst: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Resource<Conn>>"),
            "Slice 3d: trait method conn_open missing:\n{out}"
        );

        // Wire names in dispatcher match arms.
        assert!(
            out.contains(r#""[method]conn.write" =>"#),
            "Slice 3d: dispatcher arm for [method]conn.write missing"
        );
        assert!(
            out.contains(r#""[method]conn.peer-addr" =>"#),
            "Slice 3d: dispatcher arm for [method]conn.peer-addr missing"
        );
        assert!(
            out.contains(r#""[constructor]conn" =>"#),
            "Slice 3d: dispatcher arm for [constructor]conn missing"
        );
        assert!(
            out.contains(r#""[static]conn.open" =>"#),
            "Slice 3d: dispatcher arm for [static]conn.open missing"
        );

        // Dispatcher decodes the resource handle from the first arg
        // via `ctx.resource_rep` (Slice 3j — recovers the original
        // `rep` the constructor set, not the adapter-minted handle_id).
        assert!(
            out.contains("let handle_rep = _ctx.resource_rep(&handle_val)?"),
            "Slice 3j: dispatcher rep decode missing"
        );
        assert!(
            out.contains("Resource::<Conn>::from_raw(handle_rep, false)"),
            "Slice 3j: Resource wrap from rep missing"
        );

        // Emitted code parses as valid Rust.
        syn::parse_file(&out).unwrap_or_else(|e| panic!("Slice 3d output invalid Rust:\n{e}\n{out}"));
    }

    // ---- Slice 3e: cross-interface type-name collision ----

    #[test]
    fn disambiguate_cross_interface_name_collision() {
        // Same-named enum in two different interfaces →
        // wit-parser gives them distinct TypeIds; both got
        // emitted as `pub enum Reliability` at top level → E0428.
        // Slice 3e prefixes with the owning interface's Pascal.
        let src = r#"
            package demo:collide@0.1.0;
            interface link {
                enum reliability { reliable, best-effort }
                link-mtu: func() -> u16;
                link-reliability: func() -> reliability;
            }
            interface session {
                enum reliability { fast, slow }
                session-reliability: func() -> reliability;
            }
            world w {
                export link;
                export session;
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // Both prefixed forms present.
        assert!(
            out.contains("pub enum LinkReliability"),
            "Slice 3e: LinkReliability missing:\n{out}"
        );
        assert!(
            out.contains("pub enum SessionReliability"),
            "Slice 3e: SessionReliability missing:\n{out}"
        );
        // The un-prefixed base name must NOT appear as a
        // standalone declaration once disambiguation kicks in.
        assert!(
            !out.contains("pub enum Reliability {"),
            "Slice 3e: bare Reliability still emitted:\n{out}"
        );
        // Return-type of `link-reliability` on the link
        // interface accessor uses the disambiguated name.
        assert!(
            out.contains("call_link_reliability(&mut self) -> ::wasmos_runtime_api::RuntimeResult<LinkReliability>"),
            "Slice 3e: link accessor missing LinkReliability return:\n{out}"
        );
        // Same for session.
        assert!(
            out.contains("call_session_reliability(&mut self) -> ::wasmos_runtime_api::RuntimeResult<SessionReliability>"),
            "Slice 3e: session accessor missing SessionReliability return:\n{out}"
        );
        // Emitted code parses.
        syn::parse_file(&out).unwrap_or_else(|e| panic!("Slice 3e output invalid Rust:\n{e}\n{out}"));
    }

    #[test]
    fn no_prefix_when_no_collision() {
        // Sanity: unique names stay unprefixed.
        let src = r#"
            package demo:uniq@0.1.0;
            interface iface {
                enum color { red, blue }
                get-color: func() -> color;
            }
            world w { export iface; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(out.contains("pub enum Color"), "expected bare Color");
        assert!(!out.contains("pub enum IfaceColor"), "unexpected prefix");
    }

    // ---- Slice 3f: cross-module type references ----

    #[test]
    fn import_mod_pulls_outer_types_into_scope() {
        // A WIT world that imports an iface whose function
        // references a named type at outer scope. Previously
        // the generated `pub mod <ns>::<pkg>::<iface>` couldn't
        // see the top-level `pub struct Point`. Now it can via
        // `use super::super::super::*;` at the top of the mod.
        let src = r#"
            package demo:crossmod@0.1.0;
            interface geo {
                record point { x: u32, y: u32 }
                translate: func(p: point, dx: u32, dy: u32) -> point;
            }
            world w { import geo; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(
            out.contains("use super::super::super::*;"),
            "Slice 3f: `use super::super::super::*;` missing:\n{out}"
        );
        // Emitted code parses and typechecks (via syn's parse).
        syn::parse_file(&out).unwrap_or_else(|e| panic!("Slice 3f output invalid Rust:\n{e}\n{out}"));
    }

    // ---- Slice 3c regression: self-referencing type alias skip ----

    #[test]
    fn skip_self_referencing_type_alias() {
        // WIT `use iface.{X}` re-exports a resource across
        // interfaces. wit-parser creates a Type(inner) alias
        // whose Pascal-cased name matches the original.
        // Emitting `pub type Link = Link;` would collide with
        // the original `pub struct Link` (E0428) and self-
        // reference (E0391). The emitter must skip.
        let src = r#"
            package demo:re-export@0.1.0;
            interface base { resource link; }
            interface user {
                use base.{link};
                take: func(l: link);
            }
            world w {
                export base;
                export user;
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(
            !out.contains("pub type Link = Link"),
            "Slice 3c regression: self-referencing type alias emitted:\n{out}"
        );
        // The original resource decl is still present.
        assert!(
            out.contains("pub struct Link {"),
            "Slice 3c regression: original resource decl missing:\n{out}"
        );
    }

    // ---- Slice 4: resource handles ----

    #[test]
    fn emit_resource_marker_type() {
        let src = r#"
            package demo:res@0.1.0;
            interface iface {
                resource file;
            }
            world w { import iface; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(
            out.contains("pub struct File {"),
            "Slice 4: File marker missing:\n{out}"
        );
        assert!(
            out.contains("PhantomData"),
            "Slice 4: PhantomData missing"
        );
    }

    #[test]
    fn emit_resource_handle_in_function_signature() {
        let src = r#"
            package demo:res@0.1.0;
            interface iface {
                resource file;
                open: func(path: string) -> file;
                read: func(f: borrow<file>) -> string;
            }
            world w { import iface; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // Owning return
        assert!(
            out.contains("async fn open(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, path: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Resource<File>>"),
            "Slice 4: open (owned return) missing:\n{out}"
        );
        // Borrow arg
        assert!(
            out.contains("async fn read(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, f: ::wasmos_runtime_api::Resource<File>) -> ::wasmos_runtime_api::RuntimeResult<::std::string::String>"),
            "Slice 4: read (borrow arg) missing"
        );
    }

    // ---- Slice 3: guest-export accessors ----

    #[test]
    fn emit_world_export_accessor() {
        let src = r#"
            package demo:echo@0.1.0;
            world w {
                export ping-pong: func(msg: string) -> string;
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // World struct
        assert!(out.contains("pub struct W<'a>"), "W struct missing:\n{out}");
        assert!(out.contains("instance: &'a mut ::wasmos_runtime_api::Instance"));
        // Constructor
        assert!(out.contains("pub fn new(instance: &'a mut"));
        // Typed method for the export
        assert!(
            out.contains("pub async fn call_ping_pong(&mut self, msg: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<::std::string::String>"),
            "call_ping_pong signature missing:\n{out}"
        );
        // Underlying call_export invocation
        assert!(out.contains(r#"self.instance.call_export("ping-pong", &args).await"#));
    }

    #[test]
    fn emit_world_export_with_no_result() {
        let src = r#"
            package demo:sink@0.1.0;
            world w {
                export log: func(msg: string);
            }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        assert!(
            out.contains("pub async fn call_log(&mut self, msg: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<()>"),
            "call_log signature missing:\n{out}"
        );
    }

    #[test]
    fn emit_host_import_multi_method_and_no_result() {
        let src = r#"
            package demo:log@0.1.0;
            interface log {
                info: func(msg: string);
                warn: func(msg: string) -> bool;
            }
            world w { import log; }
        "#;
        let (resolve, world) = parse_wit(src);
        let out = Bindgen::new(&resolve, world).generate().expect("gen ok");
        // No-result method returns `()`, ctx first.
        assert!(
            out.contains("async fn info(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, msg: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<()>;"),
            "info signature missing:\n{out}"
        );
        // Method with bool return.
        assert!(
            out.contains("async fn warn(&self, _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>, msg: ::std::string::String) -> ::wasmos_runtime_api::RuntimeResult<bool>;"),
            "warn signature missing"
        );
    }

    #[test]
    fn rust_ident_kebab_to_snake() {
        assert_eq!(rust_ident("hello-world"), "hello_world");
        assert_eq!(rust_ident("type"), "type_"); // keyword guard
        assert_eq!(rust_ident("foo"), "foo");
    }
}
