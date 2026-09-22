//! Proc-macro companion for `wasmos-runtime-api` (ADR-0029 Phase 6.6).
//!
//! Ships the `#[host_iface]` attribute macro that generates an
//! `impl HostCall for Type` performing method dispatch by
//! kebab-cased fn name — the next-step ergonomics beyond Phase 6.4's
//! `HostCallBuilder` + `method_handler!`.
//!
//! Consumers use the re-export from `wasmos_runtime_api::host_iface`,
//! not this crate directly. See ADR-0029 §Phase 6.6.

#![deny(missing_docs)]
// This proc-macro crate's doc comments legitimately reference
// `wasmos_runtime_api::WitBridge` / `WitEnum` / `WitRecord` /
// `WitVariant` / `HostResourceType` by name (that's the semantic
// connection the derives generate impls of), but cargo's rules
// forbid a build-time dep from api-macros back on wasmos-runtime-api
// — the api crate already depends on this one. Rustdoc can't
// resolve the paths without the dep, so the workspace-wide
// `broken_intra_doc_links = "deny"` (Cargo.toml
// workspace.lints.rustdoc) would fail cargo doc on every such
// reference. Local `allow` keeps the workspace gate enforced on
// every OTHER crate.
#![allow(rustdoc::broken_intra_doc_links)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::spanned::Spanned;
use syn::{
    Attribute, Data, DeriveInput, Expr, ExprLit, Fields, GenericArgument, ImplItem, ItemImpl, Lit,
    LitStr, Meta, PathArguments, ReturnType, Type, parse_macro_input,
};

/// `#[host_iface]` — attribute macro on an `impl Foo { ... }` block
/// that generates an `impl HostCall for Foo` performing method
/// dispatch by name.
///
/// ## Basic usage
///
/// ```rust,ignore
/// use std::sync::Arc;
/// use wasmos_runtime_api::{
///     host_iface, HostCall, HostCallContext, RuntimeResult, Value,
/// };
///
/// struct MyBackend { /* state */ }
///
/// #[host_iface]
/// impl MyBackend {
///     async fn resolve_by_id(
///         &self,
///         _ctx: &mut HostCallContext<'_>,
///         args: Vec<Value>,
///     ) -> RuntimeResult<Vec<Value>> {
///         Ok(args) // echo
///     }
/// }
///
/// // Now `Arc::new(MyBackend { ... }) as Arc<dyn HostCall>` works;
/// // `impl HostCall for MyBackend { fn call(...) }` was generated.
/// ```
///
/// ## Method-name derivation
///
/// Each async fn on the impl block whose signature matches
///
/// ```rust,ignore
/// async fn NAME(&self, ctx: &mut HostCallContext<'_>, args: Vec<Value>)
///     -> RuntimeResult<Vec<Value>>
/// ```
///
/// registers under the kebab-cased NAME (`resolve_by_id` →
/// `"resolve-by-id"`). Fns that don't match the signature (helpers,
/// constructors, sync methods) are left alone.
///
/// ## Explicit method-name override
///
/// wit-bindgen uses `[method]instance.method-name` and
/// `[constructor]instance` shapes for resource-typed methods; these
/// don't fit the auto-derivation. Override with
/// `#[method("...")]`:
///
/// ```rust,ignore
/// #[host_iface]
/// impl MyBackend {
///     #[method("[method]connection.execute")]
///     async fn connection_execute(
///         &self,
///         _ctx: &mut HostCallContext<'_>,
///         args: Vec<Value>,
///     ) -> RuntimeResult<Vec<Value>> {
///         Ok(vec![])
///     }
/// }
/// ```
///
/// ## Supported return types (Phase 6.7.a + 6.7.c)
///
/// The macro inspects each fn's declared return type and generates
/// the right wrapping automatically. All returns must be of the
/// shape `RuntimeResult<T>` (equivalently `Result<T, RuntimeError>`)
/// where T is one of:
///
/// | T | Wrapping |
/// |---|---|
/// | `Vec<Value>` | passthrough |
/// | `()` | `Ok(vec![])` |
/// | `Value` | `Ok(vec![v])` |
/// | `bool` / `i8`-`i64` / `u8`-`u64` / `f32` / `f64` / `char` / `String` | wrap in matching `Value` variant |
/// | `Option<Value>` | `Value::Option(v.map(Box::new))` |
/// | `Option<primitive>` | `Value::Option(v.map(|x| Box::new(Value::V(x))))` |
/// | `Vec<u8>` | `Value::Bytes(Bytes::from(v))` |
/// | `Vec<primitive>` (T ≠ u8) | `Value::List(v.into_iter().map(Value::V).collect())` |
///
/// Nested containers (`Option<Vec<T>>`, `Vec<Option<T>>`,
/// `Vec<Vec<T>>`, `Result<Vec<Vec<T>>, E>`, …) fall through to the
/// `Custom` fallback and lift/lower through `WitBridge`. Wasmos
/// ships blanket `WitBridge` impls for `Vec<T: WitBridge>`,
/// `Option<T: WitBridge>`, and `Result<T: WitBridge, E: WitBridge>`,
/// so any nesting of primitives / `String` / user types that
/// implement `WitBridge` composes automatically.
///
/// Tuples and references aren't `WitBridge` and surface as clean
/// "trait bound not satisfied" errors at the generated call site.
///
/// ## Args (Phase 6.7.b)
///
/// Every method must take `&self` as position 0 and a `ctx: &mut
/// HostCallContext<'_>` at position 1. Positions 2+ are the
/// method's real args. Two shapes are accepted:
///
///   * **Legacy passthrough** — one arg of type `Vec<Value>`.
///     The whole args vec is handed to the method as-is (Phase
///     6.6 shape; unchanged).
///   * **Typed args** — zero or more positional args, each of a
///     supported type. The macro lifts each position out of the
///     args vec via a match on the corresponding `Value` variant,
///     emitting a clean arity-mismatch or variant-mismatch error
///     if the guest calls with wrong shape.
///
/// Supported arg types (Phase 6.7.b + 6.7.c + 6.7.d.1): `Value`,
/// primitives (`bool`, `i8`-`i64`, `u8`-`u64`, `f32`, `f64`, `char`,
/// `String`), `Option<T>` for the same T, `Vec<u8>` (from
/// `Value::Bytes`), `Vec<primitive>` (from `Value::List`), and any
/// **custom type that implements `wasmos_runtime_api::WitBridge`**
/// — usually via `#[derive(WitEnum)]`, `#[derive(WitRecord)]`, or
/// `#[derive(WitVariant)]`. (Rendered as inline code, not a
/// rustdoc intra-doc link — this proc-macro crate has no build-time
/// dep on the api crate.)
///
/// ## Custom types via `WitEnum` (Phase 6.7.d.1)
///
/// The classifier's fallback for an unknown type name is to assume
/// it implements `WitEnum`. The generated code emits
/// `<T as WitEnum>::from_value(v)?` for args and
/// `<T as WitEnum>::to_value(&v)` for returns. If the type does
/// NOT implement WitEnum, rustc surfaces a clean "trait bound not
/// satisfied" at the generated call site (serde-per-field style —
/// the diagnostic lives at the type name, not deep in generated
/// tokens).
///
/// Consumers who want a Rust `enum` to lift/lower cleanly:
///
/// ```rust,ignore
/// use wasmos_runtime_api::{host_iface, WitEnum};
///
/// #[derive(WitEnum)]
/// pub enum Loglevel {
///     Debug,   // WIT name "debug" (auto-kebab from Rust)
///     Info,
///     Warn,
///     Error,
///     #[wit_variant("panic")]  // explicit override
///     Fatal,
/// }
///
/// #[host_iface]
/// impl LoggingHost {
///     async fn log(
///         &self,
///         _ctx: &mut HostCallContext<'_>,
///         level: Loglevel,       // ← macro emits WitEnum lift
///         message: String,
///     ) -> RuntimeResult<()> {
///         // ...
///         Ok(())
///     }
/// }
/// ```
///
/// Nested containers like `Option<Vec<T>>` reach the `WitBridge`
/// fallback and compose via the blanket impls — see the return-type
/// table above for the full story. A user type in the `T` position
/// must implement `WitBridge` (usually via `#[derive(WitEnum)]` /
/// `#[derive(WitRecord)]` / `#[derive(WitVariant)]`); a naked type
/// with no such impl surfaces as a clean rustc "trait bound not
/// satisfied" at the generated call site.
///
/// Example:
///
/// ```rust,ignore
/// #[host_iface]
/// impl MyBackend {
///     async fn ping(&self, _ctx: &mut HostCallContext<'_>)
///         -> RuntimeResult<u32> { Ok(7) }
///
///     async fn resolve(
///         &self,
///         _ctx: &mut HostCallContext<'_>,
///         id: u32,
///         name: String,
///     ) -> RuntimeResult<String> {
///         Ok(format!("{name}#{id}"))
///     }
///
///     // Legacy Vec<Value> passthrough still works alongside
///     // typed methods on the same impl.
///     async fn dispatch_raw(
///         &self,
///         _ctx: &mut HostCallContext<'_>,
///         args: Vec<Value>,
///     ) -> RuntimeResult<Vec<Value>> { Ok(args) }
/// }
/// ```
#[proc_macro_attribute]
pub fn host_iface(attr: TokenStream, item: TokenStream) -> TokenStream {
    let mode = match parse_host_iface_mode(attr) {
        Ok(m) => m,
        Err(e) => return e.to_compile_error().into(),
    };
    let input = parse_macro_input!(item as ItemImpl);

    match expand_host_iface(input, mode) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// `#[host_iface]` emits `impl HostCall` (async) by default; the
/// `#[host_iface(sync)]` variant emits `impl SyncHostCall` (sync)
/// for consumers whose Host impls are naturally sync (ducklink
/// pattern — see `SyncHostCall` docstring). One flag, two paths;
/// the classifier + arg-lifting stay identical.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum HostIfaceMode {
    Async,
    Sync,
}

/// Parse the attribute list on `#[host_iface(...)]`. Accepts:
///   - empty (`#[host_iface]`) → [`HostIfaceMode::Async`]
///   - the identifier `sync` (`#[host_iface(sync)]`) →
///     [`HostIfaceMode::Sync`]
///
/// Anything else surfaces as a compile error naming the acceptable
/// values, so a typo like `#[host_iface(Sync)]` doesn't silently
/// fall through to the async path.
fn parse_host_iface_mode(attr: TokenStream) -> syn::Result<HostIfaceMode> {
    let stream: TokenStream2 = attr.into();
    if stream.is_empty() {
        return Ok(HostIfaceMode::Async);
    }
    // Accept a single `sync` identifier; anything else errors.
    let ident: syn::Ident = syn::parse2(stream.clone()).map_err(|_| {
        syn::Error::new_spanned(
            &stream,
            "#[host_iface(...)]: expected either empty or `sync` \
             (e.g. `#[host_iface]` for async, `#[host_iface(sync)]` \
             for the sync variant)",
        )
    })?;
    if ident == "sync" {
        Ok(HostIfaceMode::Sync)
    } else {
        Err(syn::Error::new_spanned(
            ident,
            "#[host_iface(...)]: only `sync` is recognized; use `#[host_iface]` \
             (empty) for the default async path",
        ))
    }
}

/// Core expansion. Split from the entry point so the parse-error
/// path can surface a syn::Error via `to_compile_error()` without
/// leaving the parsed `ItemImpl` behind.
fn expand_host_iface(input: ItemImpl, mode: HostIfaceMode) -> syn::Result<TokenStream2> {
    // We don't touch trait impls (`impl Trait for Type`) — the
    // macro is for inherent-impl blocks whose contents WE promote
    // to a trait impl.
    if input.trait_.is_some() {
        return Err(syn::Error::new_spanned(
            &input,
            "#[host_iface] must sit on an inherent impl block \
             (`impl Type { ... }`), not on a trait impl. The macro \
             GENERATES the HostCall trait impl.",
        ));
    }
    // ADR-0029 Phase 6.7 follow-up (2026-09-01): generic impl blocks
    // are supported. The generics + where-clause on the input impl
    // are spliced into the generated `impl HostCall/SyncHostCall for
    // #self_ty { ... }` block below. Consumer example:
    //
    //   #[host_iface(sync)]
    //   impl<T: AsMut<TvmHost> + Send + Sync + 'static> TvmManagerHost<T> {
    //       fn create_region(&self, ctx: &mut HostCallContext<'_>, ...) -> ... { ... }
    //   }
    //
    // expands to (elided):
    //
    //   impl<T: AsMut<TvmHost> + Send + Sync + 'static> SyncHostCall
    //       for TvmManagerHost<T>
    //   { fn call(&self, ...) { match method { ... } } }
    //
    // Removes the workaround pattern (fn-pointer extractor field)
    // used by sqlink Session 15a's `wasmos_tvm.rs`.

    let self_ty = &input.self_ty;
    let (impl_generics, _ty_generics, where_clause) = input.generics.split_for_impl();

    // Walk items, keep them all in the output as-is, but also
    // collect (registered_name, fn_name) for methods that opt in.
    let mut dispatch_arms: Vec<TokenStream2> = Vec::new();
    let mut arm_names: Vec<String> = Vec::new();
    // Phase 6.2.f — resource-drop arms are collected separately.
    // The `[resource-drop]xxx` prefix on a `#[method("...")]` name
    // routes the fn to `HostCall::on_resource_drop` instead of the
    // regular `call` dispatch. Each arm matches on the stripped
    // resource name (`xxx`) and receives a raw `rep: u32` from the
    // adapter, which the arm lifts into `Resource<T>::from_raw`.
    let mut drop_arms: Vec<TokenStream2> = Vec::new();
    let mut drop_arm_names: Vec<String> = Vec::new();

    // In async mode, methods must be `async fn`; in sync mode they
    // must be plain `fn`. The other flavour is skipped (so an impl
    // block can still carry helper fns of the wrong flavour) EXCEPT
    // when carrying `#[method("...")]` — that attribute is
    // opt-in-to-dispatch, and mismatching the mode is user error.
    let wants_async = mode == HostIfaceMode::Async;
    for item in &input.items {
        let ImplItem::Fn(fn_item) = item else {
            continue;
        };
        let fn_is_async = fn_item.sig.asyncness.is_some();
        if fn_is_async != wants_async {
            // Wrong-flavour fn: surface any `#[method]` attribute as
            // user error (they explicitly asked for this fn to
            // dispatch); otherwise treat it as a helper and skip.
            if let Some(attr) = fn_item.attrs.iter().find(|a| a.path().is_ident("method")) {
                let message = if wants_async {
                    "#[method(\"...\")] requires the fn to be `async` — \
                     HostCall::call is async."
                } else {
                    "#[method(\"...\")] requires the fn to be sync in \
                     #[host_iface(sync)] mode — SyncHostCall::call is sync."
                };
                return Err(syn::Error::new_spanned(attr, message));
            }
            continue;
        }

        let method_name = match extract_method_override(&fn_item.attrs)? {
            Some(explicit) => explicit,
            None => kebab_case(&fn_item.sig.ident.to_string()),
        };

        // Phase 6.2.f — `[resource-drop]xxx` prefixed method names
        // fork off into the on_resource_drop arm list instead of the
        // call dispatch. Everything else falls through unchanged.
        if let Some(resource_name) = method_name.strip_prefix("[resource-drop]") {
            if drop_arm_names.iter().any(|n| n == resource_name) {
                return Err(syn::Error::new_spanned(
                    &fn_item.sig.ident,
                    format!(
                        "duplicate resource-drop handler for {resource_name:?} — two fns carry \
                         `#[method(\"[resource-drop]{resource_name}\")]`"
                    ),
                ));
            }
            drop_arm_names.push(resource_name.to_string());

            let inner_ty = extract_drop_resource_inner_ty(&fn_item.sig).map_err(|e| {
                syn::Error::new(
                    fn_item.sig.inputs.span(),
                    format!("{e} (on drop handler `{}`)", fn_item.sig.ident),
                )
            })?;

            let fn_ident = &fn_item.sig.ident;
            let resource_name_lit = resource_name.to_string();
            // Sync mode drops the `.await`. The drop handler's return
            // type is `RuntimeResult<()>` (validated implicitly — a
            // wrong return type surfaces at the generated call site
            // with a clean rustc mismatch on `on_resource_drop`'s
            // required return).
            let call_expr = if wants_async {
                quote! {
                    self.#fn_ident(
                        ctx,
                        <::wasmos_runtime_api::Resource<#inner_ty>>::from_raw(__rep, true),
                    ).await
                }
            } else {
                quote! {
                    self.#fn_ident(
                        ctx,
                        <::wasmos_runtime_api::Resource<#inner_ty>>::from_raw(__rep, true),
                    )
                }
            };
            drop_arms.push(quote! {
                #resource_name_lit => { #call_expr }
            });
            continue;
        }

        if arm_names.contains(&method_name) {
            return Err(syn::Error::new_spanned(
                &fn_item.sig.ident,
                format!(
                    "duplicate method name {method_name:?} — either two fns kebab-case to the \
                     same string, or two #[method(\"...\")] overrides collide"
                ),
            ));
        }
        arm_names.push(method_name.clone());

        let fn_ident = &fn_item.sig.ident;
        // Phase 6.7.a — classify the fn's return type so we can
        // wrap single-value / unit / primitive returns automatically.
        // A method still MAY declare `RuntimeResult<Vec<Value>>` for
        // multi-value returns; that path passes through unchanged.
        let wrap = wrap_expr_for_return(&fn_item.sig.output).map_err(|e| {
            syn::Error::new(
                fn_item.sig.output.span(),
                format!("{e} (on method `{fn_ident}`)"),
            )
        })?;
        // Phase 6.7.b — analyse the fn's arg list (after &self + ctx)
        // to build the arity check + per-arg lifting preamble.
        // Backward-compat: a single `Vec<Value>` arg keeps the Phase 6.6
        // passthrough shape.
        let (preamble, call_args) = build_arg_lifts(&fn_item.sig, &method_name).map_err(|e| {
            syn::Error::new(
                fn_item.sig.inputs.span(),
                format!("{e} (on method `{fn_ident}`)"),
            )
        })?;
        // Sync mode drops the `.await` — the fn is sync, so no future
        // is produced. Async mode keeps it.
        let call_expr = if wants_async {
            quote! { self.#fn_ident(ctx, #call_args).await }
        } else {
            quote! { self.#fn_ident(ctx, #call_args) }
        };
        dispatch_arms.push(quote! {
            #method_name => {
                #preamble
                let __result = #call_expr;
                #wrap
            }
        });
    }

    // Strip the `#[method("...")]` attributes from each fn on the
    // OUTPUT impl block — they're macro-scoped, and rustc would
    // otherwise reject them as unknown attributes.
    let mut cleaned = input.clone();
    for item in &mut cleaned.items {
        if let ImplItem::Fn(f) = item {
            f.attrs.retain(|a| !a.path().is_ident("method"));
        }
    }

    // Build a display-friendly list of registered names for the
    // "unknown method" error branch.
    let registered_list = arm_names.join(", ");

    let match_body = quote! {
        match method {
            #(#dispatch_arms)*
            other => ::std::result::Result::Err(
                ::wasmos_runtime_api::RuntimeError::msg(
                    ::std::format!(
                        "#[host_iface]: no handler for method {other:?}. \
                         Registered methods: [{}]",
                        #registered_list,
                    )
                )
            ),
        }
    };

    // Phase 6.2.f — build the on_resource_drop override body if any
    // `#[method("[resource-drop]xxx")]` fns were seen. If none, the
    // trait's default no-op body applies and we emit no override at
    // all (keeps the generated impl minimal for interfaces without
    // resources or without drop-side state).
    //
    // Match layout:
    //   match resource_name {
    //     "lock-handle" => { self.lock_handle_drop(ctx, R::from_raw(rep, true)).await },
    //     ...
    //     _ => Ok(()),   // interface may declare a resource without a drop handler
    //   }
    //
    // The `_ => Ok(())` fallback mirrors the trait default: unknown
    // resource names on this interface are a no-op, not an error.
    // That way a consumer can register drop handlers for a subset of
    // an interface's resources without breaking instantiation on
    // the ones they left out.
    let drop_override = if drop_arms.is_empty() {
        quote! {}
    } else {
        let drop_match_body = quote! {
            match resource_name {
                #(#drop_arms)*
                _ => ::std::result::Result::Ok(()),
            }
        };
        if wants_async {
            quote! {
                async fn on_resource_drop(
                    &self,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                    resource_name: &str,
                    __rep: u32,
                ) -> ::wasmos_runtime_api::RuntimeResult<()> {
                    #drop_match_body
                }
            }
        } else {
            quote! {
                fn on_resource_drop(
                    &self,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                    resource_name: &str,
                    __rep: u32,
                ) -> ::wasmos_runtime_api::RuntimeResult<()> {
                    #drop_match_body
                }
            }
        }
    };

    // Async mode → `impl HostCall` behind `#[async_trait]`.
    // Sync mode  → `impl SyncHostCall` (no async_trait, no `.await`).
    //
    // Phase 6.7 follow-up (2026-09-01): #impl_generics + #where_clause
    // splice the input impl's generics into the generated trait impl.
    // For non-generic input, both expand to empty token streams so
    // the output stays identical to the pre-6.7 shape.
    let impl_block = if wants_async {
        quote! {
            #[::async_trait::async_trait]
            impl #impl_generics ::wasmos_runtime_api::HostCall for #self_ty #where_clause {
                async fn call(
                    &self,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                    method: &str,
                    args: ::std::vec::Vec<::wasmos_runtime_api::Value>,
                ) -> ::wasmos_runtime_api::RuntimeResult<
                    ::std::vec::Vec<::wasmos_runtime_api::Value>,
                > {
                    #match_body
                }

                #drop_override
            }
        }
    } else {
        quote! {
            impl #impl_generics ::wasmos_runtime_api::SyncHostCall for #self_ty #where_clause {
                fn call(
                    &self,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                    method: &str,
                    args: ::std::vec::Vec<::wasmos_runtime_api::Value>,
                ) -> ::wasmos_runtime_api::RuntimeResult<
                    ::std::vec::Vec<::wasmos_runtime_api::Value>,
                > {
                    #match_body
                }

                #drop_override
            }
        }
    };

    let expanded = quote! {
        #cleaned
        #impl_block
    };

    Ok(expanded)
}

/// Phase 6.2.f — pull the `T` out of a drop handler signed as
/// `fn(&self, ctx: &mut HostCallContext<'_>, Resource<T>) ->
/// RuntimeResult<()>`.
///
/// Drop handlers have a stricter shape than regular methods: exactly
/// one arg after `&self, ctx`, of type `Resource<T>`, no `Option`,
/// no `Vec`, no primitive. The adapter hands us a raw `rep: u32`
/// and we synthesize `Resource::<T>::from_raw(rep, true)` in the
/// generated arm — nothing else lifts sensibly from a rep alone.
///
/// Returns the `T` token stream ready to splice inside
/// `Resource::<...>`. Errors on any deviation from the expected
/// shape so a wrong signature surfaces at expansion (with the fn's
/// span attached in the caller) rather than as a confusing rustc
/// diagnostic on the generated code.
fn extract_drop_resource_inner_ty(sig: &syn::Signature) -> Result<TokenStream2, String> {
    // Skip &self.
    let mut inputs = sig.inputs.iter();
    let Some(syn::FnArg::Receiver(_)) = inputs.next() else {
        return Err("drop handler must take `&self`".to_string());
    };
    // Skip ctx (whatever its declared name — we only care about the
    // presence + count, not the name; type-checking is left to
    // rustc on the generated call site).
    if inputs.next().is_none() {
        return Err(
            "drop handler expects `ctx: &mut HostCallContext<'_>` before the \
                    Resource<T> arg (missing entirely)"
                .to_string(),
        );
    }
    // Exactly one remaining arg: Resource<T>.
    let Some(res_arg) = inputs.next() else {
        return Err("drop handler expects one `Resource<T>` arg after ctx".to_string());
    };
    if inputs.next().is_some() {
        return Err(
            "drop handler expects exactly one arg after ctx (`Resource<T>`), \
                    got more"
                .to_string(),
        );
    }
    let syn::FnArg::Typed(pat_ty) = res_arg else {
        return Err(
            "drop handler's third arg must be a typed pattern (`name: Resource<T>`)".to_string(),
        );
    };
    let Type::Path(type_path) = pat_ty.ty.as_ref() else {
        return Err("drop handler's `Resource<T>` arg must be a plain path type".to_string());
    };
    let last = type_path
        .path
        .segments
        .last()
        .ok_or_else(|| "drop handler's arg has empty type path".to_string())?;
    if last.ident != "Resource" {
        return Err(format!(
            "drop handler's arg type must be `Resource<T>`, got `{}<...>`",
            last.ident
        ));
    }
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return Err("drop handler's `Resource` needs an angle-bracketed `<T>`".to_string());
    };
    let inner = args
        .args
        .first()
        .ok_or_else(|| "drop handler's `Resource<T>` needs a type argument".to_string())?;
    let GenericArgument::Type(inner_ty) = inner else {
        return Err("drop handler's `Resource<...>` type argument must be a type".to_string());
    };
    Ok(quote! { #inner_ty })
}

/// Extract the `#[method("...")]` override on a fn, if present.
/// Returns `Ok(Some(name))` on found, `Ok(None)` on absent, `Err`
/// on malformed usage.
fn extract_method_override(attrs: &[Attribute]) -> syn::Result<Option<String>> {
    let mut found: Option<String> = None;
    for attr in attrs {
        if !attr.path().is_ident("method") {
            continue;
        }
        if found.is_some() {
            return Err(syn::Error::new_spanned(
                attr,
                "#[method(\"...\")] specified more than once on the same fn",
            ));
        }
        // Accept `#[method("...")]` (parenthesised) OR
        // `#[method = "..."]` (equals). syn represents both via Meta.
        let name: LitStr = match &attr.meta {
            Meta::List(list) => syn::parse2(list.tokens.clone()).map_err(|e| {
                syn::Error::new(
                    list.span(),
                    format!("#[method(...)] expected a string literal: {e}"),
                )
            })?,
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => s.clone(),
                _ => {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "#[method = \"...\"] expected a string literal",
                    ));
                }
            },
            Meta::Path(_) => {
                return Err(syn::Error::new_spanned(
                    attr,
                    "#[method] requires a value: use #[method(\"name\")] or #[method = \"name\"]",
                ));
            }
        };
        found = Some(name.value());
    }
    Ok(found)
}

/// Categorised shape of a method's declared return type. Phase 6.7.a
/// added primitive + unit + Value; Phase 6.7.c adds one-level
/// containers (Option, Vec, Vec<u8>=Bytes). Phase 6.7.d.1 adds
/// Custom for types that implement `wasmos_runtime_api::WitBridge`.
///
/// Not `PartialEq` because `Custom` carries a full syn::Type token
/// stream. Unit tests use pattern matching + helper predicates
/// (`is_primitive_named(...)`, etc.) instead of `assert_eq!`.
#[derive(Debug, Clone)]
enum ReturnShape {
    /// `Vec<Value>` — passthrough, no wrapping. Matches HostCall's
    /// native return type.
    Passthrough,
    /// `()` — no result, wrap as empty `Vec::new()`.
    Unit,
    /// `Value` — single result, wrap as `vec![v]`.
    Value,
    /// A primitive that maps 1:1 to a `Value` variant. The associated
    /// string is the variant name (e.g. `"U32"`, `"S64"`, `"String"`).
    Primitive(&'static str),
    /// `Option<Value>` — wrap as `Value::Option(r.map(Box::new))`.
    OptionValue,
    /// `Option<primitive>` — wrap as `Value::Option(r.map(|v|
    /// Box::new(Value::V(v))))`.
    OptionPrimitive(&'static str),
    /// `Vec<u8>` — special-cased to `Value::Bytes(Bytes::from(r))`.
    Bytes,
    /// `Vec<primitive>` for primitive T ≠ u8 — wrap as
    /// `Value::List(r.into_iter().map(|v| Value::V(v)).collect())`.
    /// `Vec<Value>` is [`ReturnShape::Passthrough`] instead (matches
    /// HostCall's native return type; see the pre-6.7.c behavior).
    VecOfPrimitive(&'static str),
    /// Phase 6.8.b — `Vec<T>` where `T: WitBridge` (custom type via
    /// derive). Wrap as `Value::List(r.into_iter().map(|e| <T as
    /// WitBridge>::to_value(&e)).collect())`. The stored
    /// `TokenStream2` is the inner type `T`; same trait-bound failure
    /// mode as [`ReturnShape::Custom`].
    VecOfCustom(TokenStream2),
    /// Phase 6.8.b Session 3 — `Option<T>` where `T: WitBridge`.
    /// Wrap as `Value::Option(r.map(|v|
    /// Box::new(<T as WitBridge>::to_value(&v))))`.
    OptionCustom(TokenStream2),
    /// Phase 6.8.b Session 3 — `Option<Resource<T>>` where
    /// `T: HostResourceType`. Wrap the Some case via
    /// `ctx.new_typed_resource::<T>(h.handle())?`; None short-
    /// circuits to `Value::Option(None)`. Requires ctx-mediated
    /// error propagation via `?` inside the wrap.
    OptionResource(TokenStream2),
    /// A custom (unknown-to-classifier) return type — assumed to
    /// implement [`wasmos_runtime_api::WitEnum`]. Emits
    /// `<T as WitEnum>::to_value(&v)`. Phase 6.7.d.1. If the type
    /// does NOT implement WitEnum, rustc surfaces a clean
    /// "trait bound not satisfied" at the generated call site.
    /// The stored `TokenStream2` is the full type path so
    /// `mod::Foo` returns lower correctly.
    Custom(TokenStream2),
    /// Phase 6.7.e — `Resource<T>` where `T: HostResourceType`.
    /// Emits a ctx-mediated lower via
    /// `ctx.new_typed_resource::<T>(handle)?`. The stored
    /// `TokenStream2` is the inner type `T`.
    Resource(TokenStream2),
}

/// Produce the wrapping expression that turns a
/// `RuntimeResult<T>` for the given return shape into a
/// `RuntimeResult<Vec<Value>>`. `__result` is the identifier the
/// dispatch arm binds to the awaited method call.
fn wrap_expr_for_return(output: &ReturnType) -> Result<TokenStream2, String> {
    let shape = classify_return(output)?;
    Ok(match shape {
        ReturnShape::Passthrough => quote! { __result },
        ReturnShape::Unit => quote! {
            __result.map(|()| ::std::vec::Vec::new())
        },
        ReturnShape::Value => quote! {
            __result.map(|__v| ::std::vec![__v])
        },
        ReturnShape::Primitive(variant) => {
            let variant_ident = syn::Ident::new(variant, proc_macro2::Span::call_site());
            quote! {
                __result.map(|__v| ::std::vec![::wasmos_runtime_api::Value::#variant_ident(__v)])
            }
        }
        // Phase 6.7.c — one-level containers.
        ReturnShape::OptionValue => quote! {
            __result.map(|__opt| ::std::vec![
                ::wasmos_runtime_api::Value::Option(
                    __opt.map(::std::boxed::Box::new)
                )
            ])
        },
        ReturnShape::OptionPrimitive(variant) => {
            let variant_ident = syn::Ident::new(variant, proc_macro2::Span::call_site());
            quote! {
                __result.map(|__opt| ::std::vec![
                    ::wasmos_runtime_api::Value::Option(
                        __opt.map(|__v| ::std::boxed::Box::new(
                            ::wasmos_runtime_api::Value::#variant_ident(__v)
                        ))
                    )
                ])
            }
        }
        ReturnShape::Bytes => quote! {
            __result.map(|__v| ::std::vec![
                ::wasmos_runtime_api::Value::Bytes(
                    ::wasmos_runtime_api::Bytes::from(__v)
                )
            ])
        },
        ReturnShape::VecOfPrimitive(variant) => {
            let variant_ident = syn::Ident::new(variant, proc_macro2::Span::call_site());
            quote! {
                __result.map(|__v| ::std::vec![
                    ::wasmos_runtime_api::Value::List(
                        __v.into_iter()
                            .map(|__e| ::wasmos_runtime_api::Value::#variant_ident(__e))
                            .collect()
                    )
                ])
            }
        }
        // Phase 6.12 Session 3c — Vec<T: WitBridgeCtx> return.
        // Previously emitted `<T as WitBridge>::to_value(&e)`; now
        // routes through the WitBridgeCtx supertrait so
        // #[wit_ctx]-derived types (with Resource<T> inside their
        // shape) marshal end-to-end. WitBridge types satisfy
        // WitBridgeCtx via the auto-emitted forwarder → strict
        // superset of the pre-3c behavior.
        ReturnShape::VecOfCustom(ty) => quote! {
            __result.and_then(|__v| {
                let mut __out: ::std::vec::Vec<::wasmos_runtime_api::Value> =
                    ::std::vec::Vec::with_capacity(__v.len());
                for __e in __v {
                    __out.push(
                        <#ty as ::wasmos_runtime_api::WitBridgeCtx>::to_value_ctx(&__e, ctx)?
                    );
                }
                ::std::result::Result::Ok(::std::vec![
                    ::wasmos_runtime_api::Value::List(__out)
                ])
            })
        },
        // Phase 6.12 Session 3c — Option<T: WitBridgeCtx> return.
        // Same rationale as VecOfCustom.
        ReturnShape::OptionCustom(ty) => quote! {
            __result.and_then(|__opt| {
                let __wired = match __opt {
                    ::std::option::Option::Some(__v) => ::std::option::Option::Some(
                        ::std::boxed::Box::new(
                            <#ty as ::wasmos_runtime_api::WitBridgeCtx>::to_value_ctx(&__v, ctx)?
                        )
                    ),
                    ::std::option::Option::None => ::std::option::Option::None,
                };
                ::std::result::Result::Ok(::std::vec![
                    ::wasmos_runtime_api::Value::Option(__wired)
                ])
            })
        },
        // Phase 6.8.b Session 3 — Option<Resource<T>> return. The
        // Some case goes through the ctx-mediated new_typed_resource
        // path (returns RuntimeResult<Value>). Uses transpose to
        // pull the inner RuntimeResult out to the outer level so `?`
        // propagates naturally.
        ReturnShape::OptionResource(inner_ty) => quote! {
            __result.and_then(|__opt| {
                let __wired = match __opt {
                    ::std::option::Option::Some(__h) => ::std::option::Option::Some(
                        ctx.new_typed_resource::<#inner_ty>(__h.handle())?
                    ),
                    ::std::option::Option::None => ::std::option::Option::None,
                };
                ::std::result::Result::Ok(::std::vec![
                    ::wasmos_runtime_api::Value::Option(
                        __wired.map(::std::boxed::Box::new)
                    )
                ])
            })
        },
        // Phase 6.7.d.1/d.2 — custom type via the WitBridge trait
        // (WitEnum + WitRecord both blanket-impl WitBridge, so
        // either shape works). Emits a trait-qualified call so a
        // non-WitBridge type surfaces as a clean "trait bound not
        // satisfied" from rustc rather than a mysterious
        // method-not-found.
        // Phase 6.12 Session 3c — routed through WitBridgeCtx so
        // #[wit_ctx]-derived types work as return types (and
        // WitBridge types keep working via the auto-emitted
        // forwarder).
        ReturnShape::Custom(ty) => quote! {
            __result.and_then(|__v| {
                <#ty as ::wasmos_runtime_api::WitBridgeCtx>::to_value_ctx(&__v, ctx)
                    .map(|__wire| ::std::vec![__wire])
            })
        },
        // Phase 6.7.e — Resource<T>. The lower goes through the
        // ctx bridge; `ctx` is in scope because the dispatch arm
        // this expression lives inside binds it. Any error from
        // new_typed_resource propagates via `?` inside the
        // async block; the outer wrap is the standard "wrap in
        // vec" pattern.
        //
        // Because new_typed_resource returns RuntimeResult<Value>,
        // we chain via and_then to keep the outer RuntimeResult
        // shape consistent. The Resource<T>'s handle() gives the
        // u32 rep that the host originally registered via
        // new_host_resource (per the Phase 6.7.e HostResourceType
        // consumer contract — host passes the rep in, gets it
        // back out).
        ReturnShape::Resource(inner_ty) => quote! {
            __result.and_then(|__r| {
                ctx.new_typed_resource::<#inner_ty>(__r.handle())
                    .map(|__v| ::std::vec![__v])
            })
        },
    })
}

/// Classify a method's declared return type. Only the `T` inside
/// `RuntimeResult<T>` (or `Result<T, _>`) is inspected; the outer
/// name lets the macro accept both aliases without hard-coding one.
fn classify_return(output: &ReturnType) -> Result<ReturnShape, String> {
    let ret_ty = match output {
        ReturnType::Default => {
            return Err(
                "#[host_iface] requires an explicit return type of `RuntimeResult<T>` \
                 (or `Result<T, RuntimeError>`). Bare `-> ()` cannot be used because \
                 the method has to return a Result the dispatch arm can `?`-propagate."
                    .to_string(),
            );
        }
        ReturnType::Type(_, ty) => ty.as_ref(),
    };

    // Expect a Type::Path whose LAST segment is either
    // `RuntimeResult<T>` or `Result<T, ...>`. syn represents both as
    // `PathArguments::AngleBracketed`; grab the first generic arg.
    let path = match ret_ty {
        Type::Path(tp) => &tp.path,
        _ => {
            return Err(
                "#[host_iface] requires the return type to be `RuntimeResult<T>` \
                 (or `Result<T, RuntimeError>`) with an angle-bracketed generic. \
                 Bare types like references or tuples are not supported."
                    .to_string(),
            );
        }
    };
    let last_seg = path.segments.last().ok_or_else(|| {
        "#[host_iface] could not resolve the return type's path segment".to_string()
    })?;
    let seg_name = last_seg.ident.to_string();
    if !(seg_name == "RuntimeResult" || seg_name == "Result") {
        return Err(format!(
            "#[host_iface] expected return type to be `RuntimeResult<T>` or \
             `Result<T, RuntimeError>`; got `{seg_name}`"
        ));
    }
    let args = match &last_seg.arguments {
        PathArguments::AngleBracketed(a) => &a.args,
        _ => {
            return Err(format!(
                "#[host_iface] expected `{seg_name}<T>` with an angle-bracketed generic argument"
            ));
        }
    };
    let inner_ty = match args.first() {
        Some(GenericArgument::Type(t)) => t,
        _ => {
            return Err(format!(
                "#[host_iface] expected the first generic argument to `{seg_name}` to be a type"
            ));
        }
    };

    classify_ok_type(inner_ty)
}

/// Categorise the T inside `RuntimeResult<T>`. Returns
/// [`ReturnShape::Passthrough`] for `Vec<Value>`,
/// [`ReturnShape::Unit`] for `()`, [`ReturnShape::Value`] for
/// `Value`, and [`ReturnShape::Primitive`] for each primitive that
/// maps 1:1 to a `Value` variant.
fn classify_ok_type(ty: &Type) -> Result<ReturnShape, String> {
    // Unit: syn represents `()` as `Type::Tuple` with empty elems.
    if let Type::Tuple(t) = ty {
        if t.elems.is_empty() {
            return Ok(ReturnShape::Unit);
        }
        return Err(
            "#[host_iface]: tuple returns are not supported yet — return `Vec<Value>` for \
             multi-value returns"
                .to_string(),
        );
    }

    let Type::Path(tp) = ty else {
        return Err(
            "#[host_iface]: unsupported return-type shape (references / arrays / trait \
             objects have no auto-wrap)"
                .to_string(),
        );
    };
    let last = tp
        .path
        .segments
        .last()
        .ok_or_else(|| "#[host_iface]: empty return-type path".to_string())?;
    let name = last.ident.to_string();

    // `Vec<...>` — three cases: `Vec<Value>` (passthrough),
    // `Vec<u8>` (Bytes special case), `Vec<primitive>` (List of
    // that primitive). Anything else errors.
    if name == "Vec" {
        return classify_vec_return(&last.arguments);
    }
    // `Option<...>` — Phase 6.7.c. `Option<Value>` or
    // `Option<primitive>`; nested containers (Option<Vec<T>> etc.)
    // are out of scope.
    if name == "Option" {
        return classify_option_return(&last.arguments);
    }

    // `Value` — single-result wrap.
    if name == "Value" {
        return Ok(ReturnShape::Value);
    }

    // Primitives that map 1:1 to a Value variant.
    if let Some(v) = classify_primitive_name(&name) {
        return Ok(ReturnShape::Primitive(v));
    }

    // Phase 6.7.e — `Resource<T>` needs a distinct ctx-mediated
    // codegen path; the Custom fallback below can't reach ctx.
    // Match on the outer path segment being `Resource` with one
    // angle-bracketed generic argument.
    if name == "Resource" {
        if let Some(inner_ty) = extract_single_generic_type(last) {
            return Ok(ReturnShape::Resource(quote! { #inner_ty }));
        }
    }

    // Phase 6.7.d.1 — fall through to Custom, assuming the type
    // impls WitEnum. rustc surfaces a "WitEnum not implemented for
    // T" error at the generated call site if the assumption is
    // wrong (serde-style per-field trait-bound feedback).
    Ok(ReturnShape::Custom(quote! { #ty }))
}

/// Pull the single generic-argument type out of a path segment
/// like `Foo<T>` — helper for the `Resource<T>` classifier.
/// Returns `None` for non-angle-bracketed or arity ≠ 1.
fn extract_single_generic_type(seg: &syn::PathSegment) -> Option<&Type> {
    let PathArguments::AngleBracketed(a) = &seg.arguments else {
        return None;
    };
    if a.args.len() != 1 {
        return None;
    }
    match a.args.first()? {
        GenericArgument::Type(t) => Some(t),
        _ => None,
    }
}

/// Classify `Vec<T>` in return position. Three cases:
///   * `Vec<Value>` → [`ReturnShape::Passthrough`]
///   * `Vec<u8>` → [`ReturnShape::Bytes`]
///   * `Vec<primitive>` → [`ReturnShape::VecOfPrimitive`]
fn classify_vec_return(args: &PathArguments) -> Result<ReturnShape, String> {
    let PathArguments::AngleBracketed(a) = args else {
        return Err(
            "#[host_iface]: `Vec` return type expected an angle-bracketed generic \
             argument"
                .to_string(),
        );
    };
    let inner_path = match a.args.first() {
        Some(GenericArgument::Type(Type::Path(inner))) => inner,
        _ => {
            return Err(
                "#[host_iface]: `Vec<T>` return supports only Value + primitive T; \
                 non-path inner types (e.g. references, tuples) are not supported"
                    .to_string(),
            );
        }
    };
    let inner_name = inner_path
        .path
        .segments
        .last()
        .ok_or_else(|| "#[host_iface]: empty inner path in Vec<T>".to_string())?
        .ident
        .to_string();
    if inner_name == "Value" {
        return Ok(ReturnShape::Passthrough);
    }
    // Vec<u8> → Bytes short-circuit. Must precede the general
    // primitive lookup because u8 also matches classify_primitive_name.
    if inner_name == "u8" {
        return Ok(ReturnShape::Bytes);
    }
    if let Some(v) = classify_primitive_name(&inner_name) {
        return Ok(ReturnShape::VecOfPrimitive(v));
    }
    // Phase 6.8.b — fall through to VecOfCustom for any inner type
    // that isn't Value / u8 / primitive. Assumes the inner type
    // impls WitBridge; a non-WitBridge type surfaces as a clean
    // "trait bound not satisfied" from rustc rather than a
    // classifier reject. Symmetric with the Custom fallback in
    // classify_arg.
    let _ = inner_name; // consumed only in the removed error branch
    Ok(ReturnShape::VecOfCustom(quote! { #inner_path }))
}

/// Classify `Option<T>` in return position. Supports `Option<Value>`
/// and `Option<primitive>`; nested containers rejected.
fn classify_option_return(args: &PathArguments) -> Result<ReturnShape, String> {
    let PathArguments::AngleBracketed(a) = args else {
        return Err(
            "#[host_iface]: `Option` return type expected an angle-bracketed generic \
             argument"
                .to_string(),
        );
    };
    let inner_path = match a.args.first() {
        Some(GenericArgument::Type(Type::Path(inner))) => inner,
        _ => {
            return Err(
                "#[host_iface]: `Option<T>` return supports only Value + primitive T; \
                 non-path inner types (e.g. references, tuples) are not supported"
                    .to_string(),
            );
        }
    };
    let inner_name = inner_path
        .path
        .segments
        .last()
        .ok_or_else(|| "#[host_iface]: empty inner path in Option<T>".to_string())?
        .ident
        .to_string();
    if inner_name == "Value" {
        return Ok(ReturnShape::OptionValue);
    }
    if let Some(v) = classify_primitive_name(&inner_name) {
        return Ok(ReturnShape::OptionPrimitive(v));
    }
    // Phase 6.8.b Session 3 — Option<Resource<T>>. Same shape rule as
    // top-level Resource<T>: recognize the outer name + one generic
    // type arg, treat the inner as HostResourceType.
    if inner_name == "Resource" {
        let last = inner_path.path.segments.last().unwrap();
        if let Some(inner_ty) = extract_single_generic_type(last) {
            return Ok(ReturnShape::OptionResource(quote! { #inner_ty }));
        }
    }
    // Phase 6.8.b Session 3 — fall through to OptionCustom, assuming
    // the inner type impls WitBridge. Same rationale as
    // ReturnShape::VecOfCustom + Custom: rustc surfaces a clean
    // trait-bound error at the generated call site if it doesn't.
    // Nested containers (Option<Vec<T>>, Option<Option<T>>) still
    // reach here and would fail at rustc; classifier stops giving a
    // dedicated diagnostic for that path — an intentional trade-off
    // for the simpler CM-host surface.
    Ok(ReturnShape::OptionCustom(quote! { #inner_path }))
}

/// Map a Rust primitive type name to the matching `Value` variant
/// name. Returns `None` for anything else. Shared between return
/// classification (Phase 6.7.a + 6.7.c) and arg classification
/// (Phase 6.7.b + 6.7.c).
fn classify_primitive_name(name: &str) -> Option<&'static str> {
    match name {
        "bool" => Some("Bool"),
        "i8" => Some("S8"),
        "i16" => Some("S16"),
        "i32" => Some("S32"),
        "i64" => Some("S64"),
        "u8" => Some("U8"),
        "u16" => Some("U16"),
        "u32" => Some("U32"),
        "u64" => Some("U64"),
        "f32" => Some("F32"),
        "f64" => Some("F64"),
        "char" => Some("Char"),
        "String" => Some("String"),
        _ => None,
    }
}

/// Categorised shape of a fn arg (Phase 6.7.b + 6.7.c + 6.7.d.1).
/// Note: the legacy `Vec<Value>` passthrough is short-circuited
/// before this enum is consulted (see [`build_arg_lifts`]) — a
/// `Vec<Value>` arg in the wrong position is caught by
/// [`classify_arg_type`] as an error.
///
/// Not `PartialEq` — see the note on [`ReturnShape`].
#[derive(Debug, Clone)]
enum ArgShape {
    /// `Value` — one positional Value moved out of `args`.
    Value,
    /// A primitive mapped to a `Value` variant. The associated
    /// string is the variant name.
    Primitive(&'static str),
    /// `Option<Value>` — lift from `Value::Option`; missing value
    /// or wrong variant surfaces as a clean error.
    OptionValue,
    /// `Option<primitive>` — lift from `Value::Option(Some(box
    /// Value::V(v)))` → `Some(v)`.
    OptionPrimitive(&'static str),
    /// `Vec<u8>` — lift from `Value::Bytes(b)` → `b.to_vec()`.
    Bytes,
    /// `Vec<primitive>` for primitive T ≠ u8 — lift from
    /// `Value::List(vs)` → `Vec<T>`, each element expected to be the
    /// matching Value variant.
    VecOfPrimitive(&'static str),
    /// Phase 6.8.b — `Vec<T>` where `T: WitBridge`. Lift from
    /// `Value::List(vs)` → `Vec<T>`, each element decoded via
    /// `<T as WitBridge>::from_value(v)?`. Symmetric with
    /// [`ReturnShape::VecOfCustom`].
    VecOfCustom(TokenStream2),
    /// Phase 6.8.b Session 3 — `Option<T>` where `T: WitBridge`.
    /// Lift from `Value::Option(Some(box v))` → `Some(<T as
    /// WitBridge>::from_value(v)?)`; `None` → `None`.
    OptionCustom(TokenStream2),
    /// Phase 6.8.b Session 3 — `Option<Resource<T>>` where
    /// `T: HostResourceType`. Lift Some via
    /// `ctx.typed_resource_rep::<T>(&v)?` + `Resource::from_raw`.
    OptionResource(TokenStream2),
    /// A custom (unknown-to-classifier) arg type — assumed to
    /// implement [`wasmos_runtime_api::WitEnum`]. Emits
    /// `<T as WitEnum>::from_value(v)?`. Phase 6.7.d.1. If the
    /// type does NOT implement WitEnum, rustc surfaces a clean
    /// "trait bound not satisfied" at the generated call site.
    /// Stored `TokenStream2` is the full type path.
    Custom(TokenStream2),
    /// Phase 6.7.e — `Resource<T>` where `T: HostResourceType`.
    /// Emits a ctx-mediated lift via
    /// `ctx.typed_resource_rep::<T>(&v)?` followed by
    /// `Resource::from_raw(rep, true)`. The stored `TokenStream2`
    /// is the inner type `T`.
    Resource(TokenStream2),
}

/// Build the arg-lifting preamble + call-args expression for one
/// method. Returns `(preamble, call_args)` where `preamble` runs
/// before the method call (arity check + per-arg `let` bindings)
/// and `call_args` is the comma-separated arg list passed to the
/// method call itself.
///
/// Skips `&self` (position 0) and the ctx arg (position 1, assumed
/// to be `&mut HostCallContext<'_>`; the macro doesn't verify the
/// type — rustc catches a wrong ctx type at the generated call
/// site). Analyses only position 2 onward.
///
/// Rules:
///   * Zero remaining args → arity check on empty args, no lifts,
///     empty call args.
///   * One remaining `Vec<Value>` → passthrough (Phase 6.6 shape);
///     no arity check, `args` passed to the method as-is.
///   * Otherwise → per-arg lifting from `args.into_iter()`.
fn build_arg_lifts(
    sig: &syn::Signature,
    method_name: &str,
) -> Result<(TokenStream2, TokenStream2), String> {
    // Skip &self (pos 0) — a method not taking self isn't a valid
    // HostCall dispatch target, but the generated call site would
    // catch that anyway.
    let mut inputs = sig.inputs.iter();
    match inputs.next() {
        Some(syn::FnArg::Receiver(_)) => {}
        _ => {
            return Err(
                "#[host_iface]: method must take `&self` as its first parameter".to_string(),
            );
        }
    }
    // Skip ctx (pos 1). Doesn't verify the type — the generated
    // call site does that via rustc's type-check.
    if inputs.next().is_none() {
        return Err(
            "#[host_iface]: method missing the `ctx: &mut HostCallContext<'_>` parameter \
             (must be the second positional arg after `&self`)"
                .to_string(),
        );
    }

    // Collect the remaining args as (ident, type).
    let mut positional: Vec<(&syn::Ident, &syn::Type)> = Vec::new();
    for arg in inputs {
        let syn::FnArg::Typed(pat_ty) = arg else {
            return Err("#[host_iface]: unexpected `self` after the second arg".to_string());
        };
        let ident = match pat_ty.pat.as_ref() {
            syn::Pat::Ident(pi) => &pi.ident,
            _ => {
                return Err(
                    "#[host_iface]: fn args must be simple bindings (no destructuring patterns)"
                        .to_string(),
                );
            }
        };
        positional.push((ident, pat_ty.ty.as_ref()));
    }

    // Zero remaining args → arity check on empty args, no bindings.
    if positional.is_empty() {
        let msg = format!("method \"{method_name}\" expects 0 args, got ");
        let preamble = quote! {
            if !args.is_empty() {
                return ::std::result::Result::Err(
                    ::wasmos_runtime_api::RuntimeError::msg(
                        ::std::format!(concat!(#msg, "{}"), args.len())
                    )
                );
            }
        };
        return Ok((preamble, quote! {}));
    }

    // One remaining `Vec<Value>` → legacy passthrough.
    if positional.len() == 1 && arg_is_vec_value(positional[0].1) {
        // No arity check — matches Phase 6.6 semantics exactly.
        return Ok((quote! {}, quote! { args }));
    }

    // Otherwise → per-arg typed lifting. Arity check first.
    let expected = positional.len();
    let arity_msg = format!("method \"{method_name}\" expects {expected} args, got ");
    let mut lifts: Vec<TokenStream2> = Vec::new();
    lifts.push(quote! {
        if args.len() != #expected {
            return ::std::result::Result::Err(
                ::wasmos_runtime_api::RuntimeError::msg(
                    ::std::format!(concat!(#arity_msg, "{}"), args.len())
                )
            );
        }
        let mut __iter = args.into_iter();
    });
    let mut call_arg_idents: Vec<TokenStream2> = Vec::new();
    for (i, (ident, ty)) in positional.iter().enumerate() {
        let shape = classify_arg_type(ty)?;
        let bind_ident = ident;
        let lift = arg_lift_expr(method_name, i, bind_ident, &shape);
        lifts.push(lift);
        call_arg_idents.push(quote! { #bind_ident });
    }
    let preamble = quote! { #(#lifts)* };
    let call_args = quote! { #(#call_arg_idents),* };
    Ok((preamble, call_args))
}

/// Check whether a type is `Vec<Value>` — for the legacy passthrough
/// arg shape.
fn arg_is_vec_value(ty: &syn::Type) -> bool {
    let Type::Path(tp) = ty else {
        return false;
    };
    let Some(last) = tp.path.segments.last() else {
        return false;
    };
    if last.ident != "Vec" {
        return false;
    }
    let PathArguments::AngleBracketed(a) = &last.arguments else {
        return false;
    };
    match a.args.first() {
        Some(GenericArgument::Type(Type::Path(inner))) => inner
            .path
            .segments
            .last()
            .map(|s| s.ident == "Value")
            .unwrap_or(false),
        _ => false,
    }
}

/// Categorise one arg type for typed lifting. `Vec<Value>` only
/// appears here as an error case (`Vec<Value>` in a multi-arg
/// signature isn't supported — it must be the sole arg for
/// passthrough). Same primitive set as [`classify_ok_type`] minus
/// `()` and `Vec<Value>`.
fn classify_arg_type(ty: &Type) -> Result<ArgShape, String> {
    let Type::Path(tp) = ty else {
        return Err(
            "#[host_iface]: unsupported arg type (references / trait objects have no typed \
             lift)"
                .to_string(),
        );
    };
    let last = tp
        .path
        .segments
        .last()
        .ok_or_else(|| "#[host_iface]: empty arg-type path".to_string())?;
    let name = last.ident.to_string();

    // `Vec<...>` — three cases mirroring the return classifier:
    //   * Vec<Value> in multi-arg sig is an error (the SOLE-arg
    //     passthrough is short-circuited in build_arg_lifts).
    //   * Vec<u8> → Bytes lift.
    //   * Vec<primitive> → List lift.
    if name == "Vec" {
        return classify_vec_arg(&last.arguments);
    }
    // `Option<...>` — Phase 6.7.c.
    if name == "Option" {
        return classify_option_arg(&last.arguments);
    }

    if name == "Value" {
        return Ok(ArgShape::Value);
    }

    if let Some(v) = classify_primitive_name(&name) {
        return Ok(ArgShape::Primitive(v));
    }

    // Phase 6.7.e — `Resource<T>` gets its own ctx-mediated
    // codegen path. Match same as classify_return.
    if name == "Resource" {
        if let Some(inner_ty) = extract_single_generic_type(last) {
            return Ok(ArgShape::Resource(quote! { #inner_ty }));
        }
    }

    // Phase 6.7.d.1 — fall through to Custom, assuming the type
    // impls WitEnum. See ReturnShape::Custom for the failure-mode
    // rationale.
    Ok(ArgShape::Custom(quote! { #ty }))
}

/// Classify `Vec<T>` in arg position.
fn classify_vec_arg(args: &PathArguments) -> Result<ArgShape, String> {
    let PathArguments::AngleBracketed(a) = args else {
        return Err(
            "#[host_iface]: `Vec` arg type expected an angle-bracketed generic argument"
                .to_string(),
        );
    };
    let inner_path = match a.args.first() {
        Some(GenericArgument::Type(Type::Path(inner))) => inner,
        _ => {
            return Err(
                "#[host_iface]: `Vec<T>` arg supports only Value + primitive T; non-path \
                 inner types are not supported"
                    .to_string(),
            );
        }
    };
    let inner_name = inner_path
        .path
        .segments
        .last()
        .ok_or_else(|| "#[host_iface]: empty inner path in Vec<T> arg".to_string())?
        .ident
        .to_string();
    if inner_name == "Value" {
        // A Vec<Value> in a multi-arg sig — legacy passthrough is
        // only valid as the SOLE arg. Surface as an error naming the
        // fix.
        return Err(
            "#[host_iface]: `Vec<Value>` arg is only supported as the SOLE arg after ctx \
             (Phase 6.6 passthrough shape). Split into individual typed args."
                .to_string(),
        );
    }
    if inner_name == "u8" {
        return Ok(ArgShape::Bytes);
    }
    if let Some(v) = classify_primitive_name(&inner_name) {
        return Ok(ArgShape::VecOfPrimitive(v));
    }
    // Phase 6.8.b — fall through to VecOfCustom. Same rationale as
    // ReturnShape::VecOfCustom + ArgShape::Custom: assume the inner
    // type impls WitBridge, let rustc surface a clean bound error
    // if it doesn't.
    let _ = inner_name;
    Ok(ArgShape::VecOfCustom(quote! { #inner_path }))
}

/// Classify `Option<T>` in arg position.
fn classify_option_arg(args: &PathArguments) -> Result<ArgShape, String> {
    let PathArguments::AngleBracketed(a) = args else {
        return Err(
            "#[host_iface]: `Option` arg type expected an angle-bracketed generic argument"
                .to_string(),
        );
    };
    let inner_path = match a.args.first() {
        Some(GenericArgument::Type(Type::Path(inner))) => inner,
        _ => {
            return Err(
                "#[host_iface]: `Option<T>` arg supports only Value + primitive T".to_string(),
            );
        }
    };
    let inner_name = inner_path
        .path
        .segments
        .last()
        .ok_or_else(|| "#[host_iface]: empty inner path in Option<T> arg".to_string())?
        .ident
        .to_string();
    if inner_name == "Value" {
        return Ok(ArgShape::OptionValue);
    }
    if let Some(v) = classify_primitive_name(&inner_name) {
        return Ok(ArgShape::OptionPrimitive(v));
    }
    // Phase 6.8.b Session 3 — Option<Resource<T>>.
    if inner_name == "Resource" {
        let last = inner_path.path.segments.last().unwrap();
        if let Some(inner_ty) = extract_single_generic_type(last) {
            return Ok(ArgShape::OptionResource(quote! { #inner_ty }));
        }
    }
    // Phase 6.8.b Session 3 — fall through to OptionCustom. Same
    // rationale as Vec<T: WitBridge> fallthrough: assume the inner
    // type impls WitBridge, let rustc surface a clean bound error
    // if not. Nested containers still fall through and would fail
    // at rustc; classifier stops giving a dedicated diagnostic for
    // that path — intentional trade-off for the CM-host surface.
    let _ = inner_name;
    Ok(ArgShape::OptionCustom(quote! { #inner_path }))
}

/// Emit the `let name = ...` binding for one positional arg. The
/// arg-position index + method name go into the error message so a
/// consumer can trace a type mismatch back to the failing call.
fn arg_lift_expr(
    method_name: &str,
    index: usize,
    bind_ident: &syn::Ident,
    shape: &ArgShape,
) -> TokenStream2 {
    match shape {
        ArgShape::Value => {
            quote! {
                let #bind_ident: ::wasmos_runtime_api::Value = __iter.next().expect("arity");
            }
        }
        ArgShape::Primitive(variant) => {
            let variant_ident = syn::Ident::new(variant, proc_macro2::Span::call_site());
            let mismatch_msg =
                format!("method \"{method_name}\" arg {index}: expected Value::{variant}, got ");
            quote! {
                let #bind_ident = match __iter.next().expect("arity") {
                    ::wasmos_runtime_api::Value::#variant_ident(__v) => __v,
                    __other => {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::RuntimeError::msg(
                                ::std::format!(concat!(#mismatch_msg, "{:?}"), __other)
                            )
                        );
                    }
                };
            }
        }
        // Phase 6.7.c — Option arg lifts.
        ArgShape::OptionValue => {
            let mismatch_msg =
                format!("method \"{method_name}\" arg {index}: expected Value::Option, got ");
            quote! {
                let #bind_ident: ::std::option::Option<::wasmos_runtime_api::Value> =
                    match __iter.next().expect("arity") {
                        ::wasmos_runtime_api::Value::Option(__inner) => {
                            __inner.map(|__b| *__b)
                        }
                        __other => {
                            return ::std::result::Result::Err(
                                ::wasmos_runtime_api::RuntimeError::msg(
                                    ::std::format!(concat!(#mismatch_msg, "{:?}"), __other)
                                )
                            );
                        }
                    };
            }
        }
        ArgShape::OptionPrimitive(variant) => {
            let variant_ident = syn::Ident::new(variant, proc_macro2::Span::call_site());
            let outer_mismatch =
                format!("method \"{method_name}\" arg {index}: expected Value::Option, got ");
            let inner_mismatch = format!(
                "method \"{method_name}\" arg {index}: Option payload expected Value::{variant}, got "
            );
            quote! {
                let #bind_ident = match __iter.next().expect("arity") {
                    ::wasmos_runtime_api::Value::Option(__inner) => {
                        match __inner {
                            ::std::option::Option::None => ::std::option::Option::None,
                            ::std::option::Option::Some(__box) => match *__box {
                                ::wasmos_runtime_api::Value::#variant_ident(__v) => {
                                    ::std::option::Option::Some(__v)
                                }
                                __other => {
                                    return ::std::result::Result::Err(
                                        ::wasmos_runtime_api::RuntimeError::msg(
                                            ::std::format!(concat!(#inner_mismatch, "{:?}"), __other)
                                        )
                                    );
                                }
                            },
                        }
                    }
                    __other => {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::RuntimeError::msg(
                                ::std::format!(concat!(#outer_mismatch, "{:?}"), __other)
                            )
                        );
                    }
                };
            }
        }
        ArgShape::Bytes => {
            // ADR-0029 D2 Session 14 (2026-09-01): Vec<u8> args accept
            // BOTH wire encodings — Value::Bytes (the wasmos canonical
            // shape, matches when the caller built the Value directly
            // via WitBridge<Bytes>::to_value) AND Value::List<Value::U8>
            // (what the wasmtime component-model async_bridge produces
            // when marshalling a WIT `list<u8>` arg from the guest).
            // Doc note in api/src/wit_enum.rs already declares them
            // wire-interchangeable; this classifier now honours that.
            let mismatch_msg = format!(
                "method \"{method_name}\" arg {index}: expected Value::Bytes or Value::List<U8>, got "
            );
            let element_mismatch = format!(
                "method \"{method_name}\" arg {index}: Value::List element must be Value::U8, got "
            );
            quote! {
                let #bind_ident: ::std::vec::Vec<u8> = match __iter.next().expect("arity") {
                    ::wasmos_runtime_api::Value::Bytes(__b) => __b.to_vec(),
                    ::wasmos_runtime_api::Value::List(__items) => {
                        let mut __out: ::std::vec::Vec<u8> =
                            ::std::vec::Vec::with_capacity(__items.len());
                        for __v in __items.into_iter() {
                            match __v {
                                ::wasmos_runtime_api::Value::U8(__b) => __out.push(__b),
                                __bad => {
                                    return ::std::result::Result::Err(
                                        ::wasmos_runtime_api::RuntimeError::msg(
                                            ::std::format!(
                                                concat!(#element_mismatch, "{:?}"),
                                                __bad
                                            )
                                        )
                                    );
                                }
                            }
                        }
                        __out
                    }
                    __other => {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::RuntimeError::msg(
                                ::std::format!(concat!(#mismatch_msg, "{:?}"), __other)
                            )
                        );
                    }
                };
            }
        }
        ArgShape::VecOfPrimitive(variant) => {
            let variant_ident = syn::Ident::new(variant, proc_macro2::Span::call_site());
            let outer_mismatch =
                format!("method \"{method_name}\" arg {index}: expected Value::List, got ");
            let inner_mismatch = format!(
                "method \"{method_name}\" arg {index}: List element expected Value::{variant}, got "
            );
            quote! {
                let #bind_ident = match __iter.next().expect("arity") {
                    ::wasmos_runtime_api::Value::List(__list) => {
                        let mut __out = ::std::vec::Vec::with_capacity(__list.len());
                        for __e in __list {
                            match __e {
                                ::wasmos_runtime_api::Value::#variant_ident(__v) => __out.push(__v),
                                __other => {
                                    return ::std::result::Result::Err(
                                        ::wasmos_runtime_api::RuntimeError::msg(
                                            ::std::format!(concat!(#inner_mismatch, "{:?}"), __other)
                                        )
                                    );
                                }
                            }
                        }
                        __out
                    }
                    __other => {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::RuntimeError::msg(
                                ::std::format!(concat!(#outer_mismatch, "{:?}"), __other)
                            )
                        );
                    }
                };
            }
        }
        // Phase 6.8.b — Vec<T: WitBridge> arg. Lift each element via
        // WitBridge::from_value; propagate the classifier's own
        // per-element diagnostic via `?`. Only the outer wrong-shape
        // (not-a-List) needs its own arg-position message.
        ArgShape::VecOfCustom(ty) => {
            let outer_mismatch =
                format!("method \"{method_name}\" arg {index}: expected Value::List, got ");
            quote! {
                let #bind_ident = match __iter.next().expect("arity") {
                    ::wasmos_runtime_api::Value::List(__list) => {
                        let mut __out = ::std::vec::Vec::with_capacity(__list.len());
                        for __e in __list {
                            __out.push(
                                <#ty as ::wasmos_runtime_api::WitBridgeCtx>::from_value_ctx(__e, ctx)?
                            );
                        }
                        __out
                    }
                    __other => {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::RuntimeError::msg(
                                ::std::format!(concat!(#outer_mismatch, "{:?}"), __other)
                            )
                        );
                    }
                };
            }
        }
        // Phase 6.7.d.1/d.2 — custom type via the WitBridge trait
        // (WitEnum + WitRecord both blanket-impl WitBridge). The
        // WitBridge::from_value implementation is responsible for
        // producing a diagnostic naming its type + the shape it
        // couldn't lift; we propagate via `?`. No arg-position
        // context wrapper because WitBridge's message already tells
        // the story clearly.
        // Phase 6.12 Session 3c — routed through WitBridgeCtx so
        // #[wit_ctx]-derived types work as arg types.
        ArgShape::Custom(ty) => {
            quote! {
                let #bind_ident = <#ty as ::wasmos_runtime_api::WitBridgeCtx>::from_value_ctx(
                    __iter.next().expect("arity"),
                    ctx,
                )?;
            }
        }
        // Phase 6.7.e — Resource<T>. `ctx.typed_resource_rep::<T>`
        // recovers the rep the host originally supplied via
        // new_typed_resource; Resource::from_raw wraps it as the
        // typed handle. The `owned: true` reflects that the
        // classifier surfaces owned handles by default — WIT's
        // `borrow<T>` shape would need a separate ArgShape
        // (deferred until a workload asks).
        ArgShape::Resource(inner_ty) => {
            quote! {
                let #bind_ident = {
                    let __arg_v = __iter.next().expect("arity");
                    let __rep = ctx.typed_resource_rep::<#inner_ty>(&__arg_v)?;
                    <::wasmos_runtime_api::Resource<#inner_ty>>::from_raw(__rep, true)
                };
            }
        }
        // Phase 6.8.b Session 3 — Option<T: WitBridge> arg. Lift
        // outer Value::Option; Some → WitBridge::from_value on the
        // inner; None passes through. Only outer wrong-shape (not-
        // Option) gets an arg-position diagnostic; inner decode
        // errors come from WitBridge itself.
        // Phase 6.12 Session 3c — routed through WitBridgeCtx.
        ArgShape::OptionCustom(ty) => {
            let outer_mismatch =
                format!("method \"{method_name}\" arg {index}: expected Value::Option, got ");
            quote! {
                let #bind_ident = match __iter.next().expect("arity") {
                    ::wasmos_runtime_api::Value::Option(::std::option::Option::Some(__boxed)) => {
                        ::std::option::Option::Some(
                            <#ty as ::wasmos_runtime_api::WitBridgeCtx>::from_value_ctx(
                                *__boxed,
                                ctx,
                            )?
                        )
                    }
                    ::wasmos_runtime_api::Value::Option(::std::option::Option::None) => {
                        ::std::option::Option::None
                    }
                    __other => {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::RuntimeError::msg(
                                ::std::format!(concat!(#outer_mismatch, "{:?}"), __other)
                            )
                        );
                    }
                };
            }
        }
        // Phase 6.8.b Session 3 — Option<Resource<T>> arg. Same
        // outer-Option lift as OptionCustom, but Some case goes
        // through the ctx-mediated typed_resource_rep path.
        ArgShape::OptionResource(inner_ty) => {
            let outer_mismatch =
                format!("method \"{method_name}\" arg {index}: expected Value::Option, got ");
            quote! {
                let #bind_ident = match __iter.next().expect("arity") {
                    ::wasmos_runtime_api::Value::Option(::std::option::Option::Some(__boxed)) => {
                        let __rep = ctx.typed_resource_rep::<#inner_ty>(&*__boxed)?;
                        ::std::option::Option::Some(
                            <::wasmos_runtime_api::Resource<#inner_ty>>::from_raw(__rep, true)
                        )
                    }
                    ::wasmos_runtime_api::Value::Option(::std::option::Option::None) => {
                        ::std::option::Option::None
                    }
                    __other => {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::RuntimeError::msg(
                                ::std::format!(concat!(#outer_mismatch, "{:?}"), __other)
                            )
                        );
                    }
                };
            }
        }
    }
}

/// Convert a Rust `snake_case` fn name to `kebab-case` for WIT
/// method naming (`resolve_by_id` → `"resolve-by-id"`).
///
/// Does NOT handle preserved-symbol shapes like
/// `[method]connection.execute` — those come through
/// `#[method("...")]` overrides.
fn kebab_case(snake: &str) -> String {
    snake.replace('_', "-")
}

/// Convert a Rust `PascalCase` variant name to `kebab-case` for WIT
/// enum-variant naming (`DebugInfo` → `"debug-info"`). Phase 6.7.d.1.
///
/// The convention matches wit-bindgen's variant-naming rule: split
/// on uppercase-boundary + digit-boundary, lower-case each token,
/// join with `-`. Consecutive uppercase (e.g. `HTTPServer`) collapse
/// to a single token boundary. Override per-variant via
/// `#[wit_variant("...")]` when the WIT name doesn't follow this
/// convention.
fn pascal_to_kebab(pascal: &str) -> String {
    let mut out = String::with_capacity(pascal.len() + 4);
    let chars: Vec<char> = pascal.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if i > 0 && ch.is_uppercase() {
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            // Boundary if: prev was lowercase (or digit), OR prev
            // was uppercase but next is lowercase (end of an
            // acronym; `HTTPServer` → `http-server`).
            let prev_lower_or_digit = prev.is_lowercase() || prev.is_ascii_digit();
            let end_of_acronym = prev.is_uppercase() && next.is_some_and(|c| c.is_lowercase());
            if prev_lower_or_digit || end_of_acronym {
                out.push('-');
            }
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// `#[derive(WitEnum)]` — proc-macro derive that implements
/// [`wasmos_runtime_api::WitEnum`] for a Rust `enum` whose variants
/// are all unit variants (no data). Phase 6.7.d.1.
///
/// The generated `to_value` maps each variant to `Value::Enum(name)`
/// where `name` is the variant's kebab-cased Rust name; override
/// per variant with `#[wit_variant("...")]`. The generated
/// `from_value` accepts `Value::Enum(name)` and dispatches by string
/// match; wrong `Value` variant or unknown enum name surface as
/// clean `RuntimeError::msg` messages naming the offending value +
/// the expected set.
///
/// ## Example
///
/// ```rust,ignore
/// use wasmos_runtime_api::{Value, WitEnum};
///
/// #[derive(Debug, PartialEq, WitEnum)]
/// pub enum Loglevel {
///     Debug,
///     Info,
///     Warn,
///     Error,
///     #[wit_variant("panic")]                 // override for a WIT
///     Fatal,                                   // name that doesn't
/// }                                            // kebab from Rust name
///
/// assert_eq!(Loglevel::Info.to_value(), Value::Enum("info".to_string()));
/// assert_eq!(
///     Loglevel::from_value(Value::Enum("panic".into())).unwrap(),
///     Loglevel::Fatal,
/// );
/// ```
///
/// ## Rejections
///
/// The derive is only valid on `enum` types whose variants are all
/// unit variants. Applying it to a struct, or an enum with a
/// tuple-/struct-shaped variant, produces a clean compile error
/// naming what's unsupported.
#[proc_macro_derive(WitEnum, attributes(wit_variant))]
pub fn derive_wit_enum(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_wit_enum(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_wit_enum(input: DeriveInput) -> syn::Result<TokenStream2> {
    let type_ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let Data::Enum(data_enum) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input,
            "#[derive(WitEnum)] is only valid on `enum` types — WIT `enum` \
             maps 1:1 to a Rust enum with unit-only variants.",
        ));
    };

    // Walk variants: collect (Ident, wit_name) pairs. Reject any
    // variant with a tuple- or struct-shaped payload.
    let mut arms: Vec<(syn::Ident, String)> = Vec::with_capacity(data_enum.variants.len());
    for variant in &data_enum.variants {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(syn::Error::new_spanned(
                &variant.ident,
                "#[derive(WitEnum)] requires every variant to be a unit variant — \
                 WIT `enum` variants carry no data. Use `#[derive(WitVariant)]` \
                 (Phase 6.7.d.2, not yet landed) for a WIT `variant` type with \
                 typed payloads.",
            ));
        }
        let wit_name = match extract_wit_variant_override(&variant.attrs)? {
            Some(explicit) => explicit,
            None => pascal_to_kebab(&variant.ident.to_string()),
        };
        arms.push((variant.ident.clone(), wit_name));
    }

    if arms.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "#[derive(WitEnum)] on an empty enum has no valid `from_value` \
             implementation (nothing to lift into) — either add variants or \
             drop the derive.",
        ));
    }

    // Build the two match arms + the expected-set slice.
    let to_value_arms = arms.iter().map(|(ident, wit)| {
        quote! {
            Self::#ident => ::wasmos_runtime_api::Value::Enum(
                ::std::string::String::from(#wit)
            ),
        }
    });
    let from_value_arms = arms.iter().map(|(ident, wit)| {
        quote! {
            #wit => ::std::result::Result::Ok(Self::#ident),
        }
    });
    let expected_names: Vec<&str> = arms.iter().map(|(_, wit)| wit.as_str()).collect();
    let type_name_lit = type_ident.to_string();

    let expanded = quote! {
        // Phase 6.12 Session 3b — WitBridgeCtx forwarder emitted
        // alongside WitBridge to satisfy the supertrait
        // requirement. The forwarder ignores ctx and delegates to
        // the no-ctx WitBridge methods.
        impl #impl_generics ::wasmos_runtime_api::WitBridgeCtx for #type_ident #ty_generics
        #where_clause
        {
            fn from_value_ctx(
                __value: ::wasmos_runtime_api::Value,
                _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
            ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                <Self as ::wasmos_runtime_api::WitBridge>::from_value(__value)
            }
            fn to_value_ctx(
                &self,
                _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
            ) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Value> {
                ::std::result::Result::Ok(<Self as ::wasmos_runtime_api::WitBridge>::to_value(self))
            }
        }

        // Phase 6.7.d.2 — the conversion logic lives on WitBridge;
        // WitEnum is a marker supertrait so consumers can bound
        // on `T: WitEnum` when they want to accept only enum-shaped
        // bridges.
        impl #impl_generics ::wasmos_runtime_api::WitBridge for #type_ident #ty_generics
        #where_clause
        {
            fn from_value(
                __value: ::wasmos_runtime_api::Value,
            ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                let ::wasmos_runtime_api::Value::Enum(__name) = __value else {
                    return ::std::result::Result::Err(
                        ::wasmos_runtime_api::wit_enum::wit_enum_not_enum(
                            #type_name_lit,
                            &__value,
                        )
                    );
                };
                match __name.as_str() {
                    #(#from_value_arms)*
                    __other => ::std::result::Result::Err(
                        ::wasmos_runtime_api::wit_enum::wit_enum_unknown_variant(
                            #type_name_lit,
                            __other,
                            &[#(#expected_names),*],
                        )
                    ),
                }
            }

            fn to_value(&self) -> ::wasmos_runtime_api::Value {
                match self {
                    #(#to_value_arms)*
                }
            }
        }

        impl #impl_generics ::wasmos_runtime_api::WitEnum for #type_ident #ty_generics
        #where_clause
        {}
    };
    Ok(expanded)
}

/// Extract the `#[wit_variant("...")]` override on an enum variant,
/// if present. Symmetric to `extract_method_override` for `#[method]`.
fn extract_wit_variant_override(attrs: &[Attribute]) -> syn::Result<Option<String>> {
    let mut found: Option<String> = None;
    for attr in attrs {
        if !attr.path().is_ident("wit_variant") {
            continue;
        }
        if found.is_some() {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_variant(\"...\")] specified more than once on the same variant",
            ));
        }
        let name: LitStr = match &attr.meta {
            Meta::List(list) => syn::parse2(list.tokens.clone()).map_err(|e| {
                syn::Error::new(
                    list.span(),
                    format!("#[wit_variant(...)] expected a string literal: {e}"),
                )
            })?,
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => s.clone(),
                _ => {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "#[wit_variant = \"...\"] expected a string literal",
                    ));
                }
            },
            Meta::Path(_) => {
                return Err(syn::Error::new_spanned(
                    attr,
                    "#[wit_variant] requires a value: use \
                     #[wit_variant(\"name\")] or #[wit_variant = \"name\"]",
                ));
            }
        };
        found = Some(name.value());
    }
    Ok(found)
}

/// `#[derive(WitRecord)]` — proc-macro derive that implements
/// [`wasmos_runtime_api::WitBridge`] + [`wasmos_runtime_api::WitRecord`]
/// for a Rust `struct` with named fields (Phase 6.7.d.2).
///
/// The generated `to_value` emits `Value::Record(vec![(field_wit_name,
/// field.to_value()), ...])` — each field's `to_value` comes from
/// its own `WitBridge` impl (primitives + Value + String have blanket
/// impls; nested types must impl `WitBridge` themselves via
/// `#[derive(WitEnum)]` / `#[derive(WitRecord)]` / hand-written).
///
/// The generated `from_value` accepts `Value::Record(pairs)`, walks
/// `pairs` by name, and lifts each field via its `WitBridge` impl.
/// Missing fields surface as `RuntimeError` naming the type + field.
/// Extra fields on the input Value are silently ignored (matches
/// the WIT type-system "record is an unordered set of named
/// fields" semantics — the WIT type check enforces the field-set
/// match at the boundary).
///
/// ## Field naming
///
/// Rust `snake_case` → WIT `kebab-case` (`default_value` →
/// `"default-value"`). Override per-field with
/// `#[wit_field("...")]`.
///
/// ## Field types supported (Phase 6.7.d.2)
///
/// Any type that implements [`WitBridge`]:
///   - Primitives via workspace blanket impls (Phase 6.7.d.2 —
///     `impl WitBridge for T` for each primitive listed below)
///   - `Value` itself (via a blanket impl)
///   - Nested WitEnum / WitRecord types
///
/// Unsupported (compile errors): tuple structs, unit structs,
/// generic structs. `Option<T>` and `Vec<T>` fields land in
/// Phase 6.7.d.2.b.
///
/// ## Example
///
/// ```rust,ignore
/// use wasmos_runtime_api::{Value, WitEnum, WitRecord};
///
/// #[derive(WitEnum)]
/// pub enum Loglevel { Debug, Info, Warn, Error }
///
/// #[derive(WitRecord)]
/// pub struct Logfield {
///     pub key: String,           // → "key"
///     pub value: String,         // → "value"
///     #[wit_field("default-level")]
///     pub level: Loglevel,       // ← nested WitBridge via WitEnum
/// }
/// ```
#[proc_macro_derive(WitRecord, attributes(wit_field, wit_ctx))]
pub fn derive_wit_record(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_wit_record(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_wit_record(input: DeriveInput) -> syn::Result<TokenStream2> {
    let type_ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    // Phase 6.12 Session 2 — `#[wit_ctx]` container flag opts into
    // the ctx-aware codec.
    let ctx_mode = extract_wit_ctx_flag(&input.attrs)?;

    let Data::Struct(data_struct) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input,
            "#[derive(WitRecord)] is only valid on `struct` types — WIT `record` \
             maps 1:1 to a Rust struct with named fields.",
        ));
    };

    // Only named-field structs are valid record shapes.
    let named_fields = match &data_struct.fields {
        Fields::Named(named) => &named.named,
        Fields::Unit => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "#[derive(WitRecord)] does not apply to unit structs — WIT records \
                 have at least one field. If you need a marker/singleton, use a \
                 unit-variant `enum` + `#[derive(WitEnum)]`.",
            ));
        }
        Fields::Unnamed(_) => {
            return Err(syn::Error::new_spanned(
                &data_struct.fields,
                "#[derive(WitRecord)] does not apply to tuple structs — WIT records \
                 have named fields. Convert to a named-field struct.",
            ));
        }
    };

    if named_fields.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "#[derive(WitRecord)] on an empty struct has no fields to bridge — \
             drop the derive or add fields.",
        ));
    }

    // Walk fields: collect (Rust field ident, WIT name, field type token stream).
    let mut fields: Vec<(&syn::Ident, String, &syn::Type)> = Vec::with_capacity(named_fields.len());
    for field in named_fields {
        let ident = field.ident.as_ref().expect("named field has ident");
        let wit_name = match extract_wit_field_override(&field.attrs)? {
            Some(explicit) => explicit,
            None => kebab_case(&ident.to_string()),
        };
        fields.push((ident, wit_name, &field.ty));
    }

    let type_name_lit = type_ident.to_string();
    let field_idents: Vec<&syn::Ident> = fields.iter().map(|(i, _, _)| *i).collect();

    let expanded = if ctx_mode {
        // ── Phase 6.12 Session 2 — WitBridgeCtx path ────────────
        //
        // Each field/lower goes through <T as WitBridgeCtx>::
        // to_value_ctx(&self.#ident, ctx)? — allowing Resource<T>
        // (and any WitBridgeCtx-emitting nested type) to marshal
        // through the ctx-mediated resource table. Non-ctx-needing
        // fields (String, WitEnum, plain WitRecord, etc.) hit the
        // blanket WitBridge→WitBridgeCtx forwarder unchanged.
        //
        // Skip the WitRecord marker impl — its supertrait is
        // WitBridge, which we're not emitting here. Consumers who
        // need the marker use the no-ctx form of the derive.
        let to_pairs_ctx = fields.iter().map(|(ident, wit, ty)| {
            quote! {
                __pairs.push((
                    ::std::string::String::from(#wit),
                    <#ty as ::wasmos_runtime_api::WitBridgeCtx>::to_value_ctx(&self.#ident, ctx)?,
                ));
            }
        });
        let field_lifts_ctx = fields.iter().map(|(ident, wit, ty)| {
            quote! {
                let #ident: #ty = {
                    let __field = __pairs.iter().find(|(__n, _)| __n == #wit).map(|(_, __v)| __v);
                    let ::std::option::Option::Some(__v) = __field else {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_record_missing_field(
                                #type_name_lit, #wit,
                            )
                        );
                    };
                    <#ty as ::wasmos_runtime_api::WitBridgeCtx>::from_value_ctx(
                        __v.clone(),
                        ctx,
                    )?
                };
            }
        });
        quote! {
            impl #impl_generics ::wasmos_runtime_api::WitBridgeCtx for #type_ident #ty_generics
            #where_clause
            {
                fn from_value_ctx(
                    __value: ::wasmos_runtime_api::Value,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                    let ::wasmos_runtime_api::Value::Record(__pairs) = __value else {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_record_not_record(
                                #type_name_lit,
                                &__value,
                            )
                        );
                    };
                    #(#field_lifts_ctx)*
                    ::std::result::Result::Ok(Self { #(#field_idents),* })
                }

                fn to_value_ctx(
                    &self,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Value> {
                    // Capacity would need per-field ident enumeration
                    // to compute exactly — plain Vec::new keeps the
                    // codegen readable; realloc cost is negligible
                    // versus the ctx-mediated resource work each field
                    // may do.
                    let mut __pairs: ::std::vec::Vec<(
                        ::std::string::String,
                        ::wasmos_runtime_api::Value,
                    )> = ::std::vec::Vec::new();
                    #(#to_pairs_ctx)*
                    ::std::result::Result::Ok(::wasmos_runtime_api::Value::Record(__pairs))
                }
            }
        }
    } else {
        // ── Original WitBridge path — unchanged ────────────────
        let to_value_pairs = fields.iter().map(|(ident, wit, ty)| {
            quote! {
                (
                    ::std::string::String::from(#wit),
                    <#ty as ::wasmos_runtime_api::WitBridge>::to_value(&self.#ident),
                ),
            }
        });
        let field_lifts = fields.iter().map(|(ident, wit, ty)| {
            quote! {
                let #ident: #ty = {
                    let __field = __pairs.iter().find(|(__n, _)| __n == #wit).map(|(_, __v)| __v);
                    let Some(__v) = __field else {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_record_missing_field(
                                #type_name_lit, #wit,
                            )
                        );
                    };
                    // WitBridge::from_value takes an owned Value; clone
                    // the field's payload (Value is Clone). Deep clones
                    // for List/Record are unavoidable at this seam;
                    // consumers that need zero-copy fall back to
                    // Vec<Value> passthrough and destructure manually.
                    <#ty as ::wasmos_runtime_api::WitBridge>::from_value(__v.clone())?
                };
            }
        });
        quote! {
            // Phase 6.12 Session 3b forwarder — WitBridgeCtx
            // supertrait requirement, ctx ignored.
            impl #impl_generics ::wasmos_runtime_api::WitBridgeCtx for #type_ident #ty_generics
            #where_clause
            {
                fn from_value_ctx(
                    __value: ::wasmos_runtime_api::Value,
                    _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                    <Self as ::wasmos_runtime_api::WitBridge>::from_value(__value)
                }
                fn to_value_ctx(
                    &self,
                    _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Value> {
                    ::std::result::Result::Ok(
                        <Self as ::wasmos_runtime_api::WitBridge>::to_value(self)
                    )
                }
            }

            impl #impl_generics ::wasmos_runtime_api::WitBridge for #type_ident #ty_generics
            #where_clause
            {
                fn from_value(
                    __value: ::wasmos_runtime_api::Value,
                ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                    let ::wasmos_runtime_api::Value::Record(__pairs) = __value else {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_record_not_record(
                                #type_name_lit,
                                &__value,
                            )
                        );
                    };
                    #(#field_lifts)*
                    ::std::result::Result::Ok(Self { #(#field_idents),* })
                }

                fn to_value(&self) -> ::wasmos_runtime_api::Value {
                    ::wasmos_runtime_api::Value::Record(::std::vec![
                        #(#to_value_pairs)*
                    ])
                }
            }

            impl #impl_generics ::wasmos_runtime_api::WitRecord for #type_ident #ty_generics
            #where_clause
            {}
        }
    };
    Ok(expanded)
}

/// Extract the `#[wit_field("...")]` override on a struct field.
/// Symmetric to `extract_wit_variant_override` for enum variants.
/// Container-level flag: `#[wit_ctx]` on a `WitRecord` or
/// `WitVariant` derive opts INTO the ctx-aware codec route
/// (Phase 6.12 Session 2). When present, the derive emits an
/// `impl WitBridgeCtx` (each field/payload lift/lower calls
/// `<T as WitBridgeCtx>::from_value_ctx / to_value_ctx`) and
/// SKIPS the `impl WitBridge` + marker (`WitRecord` /
/// `WitVariant`) since both require WitBridge as a supertrait.
///
/// Absence keeps the historical behavior: emit both WitBridge
/// AND the marker impl.
///
/// Bare path attribute — `#[wit_ctx]` only. No arguments.
fn extract_wit_ctx_flag(attrs: &[Attribute]) -> syn::Result<bool> {
    let mut found = false;
    for attr in attrs {
        if !attr.path().is_ident("wit_ctx") {
            continue;
        }
        // Require the bare-path form. `#[wit_ctx(...)]` or
        // `#[wit_ctx = ...]` are misuse — the flag has no value.
        if !matches!(&attr.meta, Meta::Path(_)) {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_ctx] is a bare-path flag — remove the `(...)` / `= ...` \
                 payload. See Phase 6.12 Session 2 for the trait it opts into.",
            ));
        }
        if found {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_ctx] specified more than once on the same type",
            ));
        }
        found = true;
    }
    Ok(found)
}

fn extract_wit_field_override(attrs: &[Attribute]) -> syn::Result<Option<String>> {
    let mut found: Option<String> = None;
    for attr in attrs {
        if !attr.path().is_ident("wit_field") {
            continue;
        }
        if found.is_some() {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_field(\"...\")] specified more than once on the same field",
            ));
        }
        let name: LitStr = match &attr.meta {
            Meta::List(list) => syn::parse2(list.tokens.clone()).map_err(|e| {
                syn::Error::new(
                    list.span(),
                    format!("#[wit_field(...)] expected a string literal: {e}"),
                )
            })?,
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => s.clone(),
                _ => {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "#[wit_field = \"...\"] expected a string literal",
                    ));
                }
            },
            Meta::Path(_) => {
                return Err(syn::Error::new_spanned(
                    attr,
                    "#[wit_field] requires a value: use \
                     #[wit_field(\"name\")] or #[wit_field = \"name\"]",
                ));
            }
        };
        found = Some(name.value());
    }
    Ok(found)
}

/// `#[derive(WitVariant)]` — proc-macro derive that implements
/// [`wasmos_runtime_api::WitBridge`] +
/// [`wasmos_runtime_api::WitVariant`] for a Rust `enum` whose
/// variants carry payloads (Phase 6.7.d.3). Maps to
/// `Value::Variant { discriminant, payload }`.
///
/// ## Supported variant shapes
///
///   * **Unit variant** (`Shutdown`) — no payload; lifts/lowers
///     against `Value::Variant { discriminant, payload: None }`.
///   * **Single-field tuple variant** (`RegisterOption(SettingType)`) —
///     the payload IS the field. Lifts/lowers against
///     `payload: Some(Box::new(field.to_value()))`.
///   * **Named-field ("struct") variant** (`LogFields { level,
///     message }`) — the payload is a `Value::Record` with each
///     field lifted via `WitBridge`.
///
/// ## Unsupported
///
///   * Multi-field tuple variants (`Foo(A, B, C)`) — WIT variant
///     cases hold a single payload; wrap in a named-field
///     variant. Rejected with a clean compile error naming the
///     offending variant.
///   * Empty enums — no `from_value` implementation possible.
///
/// ## Case naming
///
/// Rust `PascalCase` variant name → WIT `kebab-case` case name
/// (`LogFields` → `"log-fields"`). Override per-case with
/// `#[wit_case("...")]`.
///
/// ## Example
///
/// ```rust,ignore
/// use wasmos_runtime_api::{WitBridge, WitEnum, WitVariant};
///
/// #[derive(WitEnum)]
/// pub enum Loglevel { Debug, Info, Warn, Error }
///
/// #[derive(WitVariant)]
/// pub enum ExtensionRequest {
///     Shutdown,                                  // unit case
///     Log(Loglevel),                             // single-field tuple case
///     LogFields { level: Loglevel, message: String }, // named-field case
///     #[wit_case("open-connection")]
///     OpenConn(String),                          // explicit case-name override
/// }
/// ```
///
/// Nested WitBridge composition works: a variant case can carry
/// primitives, WitEnum, WitRecord, WitVariant, or any of the
/// container blanket impls (`Option<T>`, `Vec<T>`, `Bytes`).
#[proc_macro_derive(WitVariant, attributes(wit_case, wit_ctx))]
pub fn derive_wit_variant(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_wit_variant(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_wit_variant(input: DeriveInput) -> syn::Result<TokenStream2> {
    let type_ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    // Phase 6.12 Session 2 — same #[wit_ctx] container flag as
    // WitRecord. When set: emit impl WitBridgeCtx (each variant
    // payload lifts/lowers through WitBridgeCtx), skip WitBridge +
    // the WitVariant marker.
    let ctx_mode = extract_wit_ctx_flag(&input.attrs)?;

    let Data::Enum(data_enum) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input,
            "#[derive(WitVariant)] is only valid on `enum` types — WIT `variant` \
             maps 1:1 to a Rust enum with payloaded (or unit) cases. Use \
             `#[derive(WitEnum)]` for unit-only enums, or `#[derive(WitRecord)]` \
             for structs.",
        ));
    };
    if data_enum.variants.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "#[derive(WitVariant)] on an empty enum has no cases to bridge — \
             drop the derive or add variants.",
        ));
    }

    // Categorise every variant so we can generate both to_value and
    // from_value arms.
    enum CaseShape<'a> {
        Unit,
        Single(&'a syn::Type),
        Struct(Vec<(&'a syn::Ident, String, &'a syn::Type)>),
    }
    struct Case<'a> {
        ident: syn::Ident,
        wit_name: String,
        shape: CaseShape<'a>,
    }

    let mut cases: Vec<Case<'_>> = Vec::with_capacity(data_enum.variants.len());
    for variant in &data_enum.variants {
        let wit_name = match extract_wit_case_override(&variant.attrs)? {
            Some(explicit) => explicit,
            None => pascal_to_kebab(&variant.ident.to_string()),
        };
        let shape = match &variant.fields {
            Fields::Unit => CaseShape::Unit,
            Fields::Unnamed(unnamed) => {
                if unnamed.unnamed.len() != 1 {
                    return Err(syn::Error::new_spanned(
                        &variant.fields,
                        "#[derive(WitVariant)] does not support multi-field tuple \
                         variants — WIT `variant` case holds a single payload type. \
                         Convert to a named-field (`Case { a, b, ... }`) variant so \
                         the payload becomes a Value::Record.",
                    ));
                }
                let ty = &unnamed.unnamed.first().unwrap().ty;
                CaseShape::Single(ty)
            }
            Fields::Named(named) => {
                let mut fields: Vec<(&syn::Ident, String, &syn::Type)> =
                    Vec::with_capacity(named.named.len());
                for field in &named.named {
                    let ident = field.ident.as_ref().expect("named field has ident");
                    let wit = match extract_wit_field_override(&field.attrs)? {
                        Some(explicit) => explicit,
                        None => kebab_case(&ident.to_string()),
                    };
                    fields.push((ident, wit, &field.ty));
                }
                CaseShape::Struct(fields)
            }
        };
        cases.push(Case {
            ident: variant.ident.clone(),
            wit_name,
            shape,
        });
    }

    // Build the to_value match arms.
    let to_value_arms = cases.iter().map(|c| {
        let case_ident = &c.ident;
        let wit_name = &c.wit_name;
        match &c.shape {
            CaseShape::Unit => quote! {
                Self::#case_ident => ::wasmos_runtime_api::Value::Variant {
                    discriminant: ::std::string::String::from(#wit_name),
                    payload: ::std::option::Option::None,
                },
            },
            CaseShape::Single(ty) => quote! {
                Self::#case_ident(__inner) => ::wasmos_runtime_api::Value::Variant {
                    discriminant: ::std::string::String::from(#wit_name),
                    payload: ::std::option::Option::Some(::std::boxed::Box::new(
                        <#ty as ::wasmos_runtime_api::WitBridge>::to_value(__inner)
                    )),
                },
            },
            CaseShape::Struct(fields) => {
                let field_binds = fields.iter().map(|(id, _, _)| quote! { #id });
                let record_pairs = fields.iter().map(|(id, wit, ty)| {
                    quote! {
                        (
                            ::std::string::String::from(#wit),
                            <#ty as ::wasmos_runtime_api::WitBridge>::to_value(#id),
                        ),
                    }
                });
                quote! {
                    Self::#case_ident { #(#field_binds),* } =>
                        ::wasmos_runtime_api::Value::Variant {
                            discriminant: ::std::string::String::from(#wit_name),
                            payload: ::std::option::Option::Some(::std::boxed::Box::new(
                                ::wasmos_runtime_api::Value::Record(::std::vec![
                                    #(#record_pairs)*
                                ])
                            )),
                        },
                }
            }
        }
    });

    // Build the from_value discriminant → case arms.
    let type_name_lit = type_ident.to_string();
    let from_value_arms = cases.iter().map(|c| {
        let case_ident = &c.ident;
        let wit_name = &c.wit_name;
        let case_lit = wit_name.clone();
        match &c.shape {
            CaseShape::Unit => quote! {
                #wit_name => {
                    if let ::std::option::Option::Some(__p) = __payload {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_variant_unexpected_payload(
                                #type_name_lit, #case_lit, &*__p,
                            )
                        );
                    }
                    ::std::result::Result::Ok(Self::#case_ident)
                }
            },
            CaseShape::Single(ty) => quote! {
                #wit_name => {
                    let __p = __payload.ok_or_else(||
                        ::wasmos_runtime_api::wit_enum::wit_variant_missing_payload(
                            #type_name_lit, #case_lit,
                        )
                    )?;
                    ::std::result::Result::Ok(Self::#case_ident(
                        <#ty as ::wasmos_runtime_api::WitBridge>::from_value(*__p)?
                    ))
                }
            },
            CaseShape::Struct(fields) => {
                let field_lifts = fields.iter().map(|(id, wit, ty)| {
                    quote! {
                        let #id: #ty = {
                            let __v = __pairs.iter()
                                .find(|(__n, _)| __n == #wit)
                                .map(|(_, __vref)| __vref);
                            let ::std::option::Option::Some(__vref) = __v else {
                                return ::std::result::Result::Err(
                                    ::wasmos_runtime_api::wit_enum::wit_record_missing_field(
                                        #type_name_lit, #wit,
                                    )
                                );
                            };
                            <#ty as ::wasmos_runtime_api::WitBridge>::from_value(__vref.clone())?
                        };
                    }
                });
                let field_idents = fields.iter().map(|(id, _, _)| *id);
                quote! {
                    #wit_name => {
                        let __p = __payload.ok_or_else(||
                            ::wasmos_runtime_api::wit_enum::wit_variant_missing_payload(
                                #type_name_lit, #case_lit,
                            )
                        )?;
                        let ::wasmos_runtime_api::Value::Record(__pairs) = *__p else {
                            return ::std::result::Result::Err(
                                ::wasmos_runtime_api::RuntimeError::msg(::std::format!(
                                    "WitVariant::from_value for {}: case {:?} expected a \
                                     Value::Record payload for named-field variant",
                                    #type_name_lit, #case_lit,
                                ))
                            );
                        };
                        #(#field_lifts)*
                        ::std::result::Result::Ok(Self::#case_ident { #(#field_idents),* })
                    }
                }
            }
        }
    });
    let expected_names: Vec<&str> = cases.iter().map(|c| c.wit_name.as_str()).collect();

    // ── Phase 6.12 Session 2 — ctx-parallel arm builders ─────────
    //
    // Only materialised when ctx_mode is set. Each variant case's
    // to_value_ctx arm calls WitBridgeCtx::to_value_ctx on its
    // payload (allowing Resource<T> inside a variant), returning
    // Ok(Value::Variant { .. }). Symmetric from_value_ctx arms
    // lift via WitBridgeCtx::from_value_ctx.
    let to_value_ctx_arms = cases.iter().map(|c| {
        let case_ident = &c.ident;
        let wit_name = &c.wit_name;
        match &c.shape {
            CaseShape::Unit => quote! {
                Self::#case_ident => ::std::result::Result::Ok(
                    ::wasmos_runtime_api::Value::Variant {
                        discriminant: ::std::string::String::from(#wit_name),
                        payload: ::std::option::Option::None,
                    }
                ),
            },
            CaseShape::Single(ty) => quote! {
                Self::#case_ident(__inner) => {
                    let __v = <#ty as ::wasmos_runtime_api::WitBridgeCtx>::to_value_ctx(__inner, ctx)?;
                    ::std::result::Result::Ok(::wasmos_runtime_api::Value::Variant {
                        discriminant: ::std::string::String::from(#wit_name),
                        payload: ::std::option::Option::Some(::std::boxed::Box::new(__v)),
                    })
                },
            },
            CaseShape::Struct(fields) => {
                let field_binds = fields.iter().map(|(id, _, _)| quote! { #id });
                let pair_pushes = fields.iter().map(|(id, wit, ty)| quote! {
                    __pairs.push((
                        ::std::string::String::from(#wit),
                        <#ty as ::wasmos_runtime_api::WitBridgeCtx>::to_value_ctx(#id, ctx)?,
                    ));
                });
                quote! {
                    Self::#case_ident { #(#field_binds),* } => {
                        let mut __pairs: ::std::vec::Vec<(
                            ::std::string::String,
                            ::wasmos_runtime_api::Value,
                        )> = ::std::vec::Vec::new();
                        #(#pair_pushes)*
                        ::std::result::Result::Ok(::wasmos_runtime_api::Value::Variant {
                            discriminant: ::std::string::String::from(#wit_name),
                            payload: ::std::option::Option::Some(::std::boxed::Box::new(
                                ::wasmos_runtime_api::Value::Record(__pairs)
                            )),
                        })
                    }
                }
            }
        }
    });
    let from_value_ctx_arms = cases.iter().map(|c| {
        let case_ident = &c.ident;
        let wit_name = &c.wit_name;
        let case_lit = wit_name.clone();
        match &c.shape {
            CaseShape::Unit => quote! {
                #wit_name => {
                    if let ::std::option::Option::Some(__p) = __payload {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_variant_unexpected_payload(
                                #type_name_lit, #case_lit, &*__p,
                            )
                        );
                    }
                    ::std::result::Result::Ok(Self::#case_ident)
                }
            },
            CaseShape::Single(ty) => quote! {
                #wit_name => {
                    let __p = __payload.ok_or_else(||
                        ::wasmos_runtime_api::wit_enum::wit_variant_missing_payload(
                            #type_name_lit, #case_lit,
                        )
                    )?;
                    ::std::result::Result::Ok(Self::#case_ident(
                        <#ty as ::wasmos_runtime_api::WitBridgeCtx>::from_value_ctx(*__p, ctx)?
                    ))
                }
            },
            CaseShape::Struct(fields) => {
                let field_lifts = fields.iter().map(|(id, wit, ty)| {
                    quote! {
                        let #id: #ty = {
                            let __v = __pairs.iter()
                                .find(|(__n, _)| __n == #wit)
                                .map(|(_, __vref)| __vref);
                            let ::std::option::Option::Some(__vref) = __v else {
                                return ::std::result::Result::Err(
                                    ::wasmos_runtime_api::wit_enum::wit_record_missing_field(
                                        #type_name_lit, #wit,
                                    )
                                );
                            };
                            <#ty as ::wasmos_runtime_api::WitBridgeCtx>::from_value_ctx(
                                __vref.clone(),
                                ctx,
                            )?
                        };
                    }
                });
                let field_idents = fields.iter().map(|(id, _, _)| *id);
                quote! {
                    #wit_name => {
                        let __p = __payload.ok_or_else(||
                            ::wasmos_runtime_api::wit_enum::wit_variant_missing_payload(
                                #type_name_lit, #case_lit,
                            )
                        )?;
                        let ::wasmos_runtime_api::Value::Record(__pairs) = *__p else {
                            return ::std::result::Result::Err(
                                ::wasmos_runtime_api::RuntimeError::msg(::std::format!(
                                    "WitVariant::from_value_ctx for {}: case {:?} expected a \
                                     Value::Record payload for named-field variant",
                                    #type_name_lit, #case_lit,
                                ))
                            );
                        };
                        #(#field_lifts)*
                        ::std::result::Result::Ok(Self::#case_ident { #(#field_idents),* })
                    }
                }
            }
        }
    });

    let expanded = if ctx_mode {
        quote! {
            impl #impl_generics ::wasmos_runtime_api::WitBridgeCtx for #type_ident #ty_generics
            #where_clause
            {
                fn from_value_ctx(
                    __value: ::wasmos_runtime_api::Value,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                    let ::wasmos_runtime_api::Value::Variant {
                        discriminant: __disc,
                        payload: __payload,
                    } = __value else {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_variant_not_variant(
                                #type_name_lit,
                                &__value,
                            )
                        );
                    };
                    match __disc.as_str() {
                        #(#from_value_ctx_arms)*
                        __other => ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_variant_unknown_case(
                                #type_name_lit,
                                __other,
                                &[#(#expected_names),*],
                            )
                        ),
                    }
                }

                fn to_value_ctx(
                    &self,
                    ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Value> {
                    match self {
                        #(#to_value_ctx_arms)*
                    }
                }
            }
        }
    } else {
        quote! {
            // Phase 6.12 Session 3b forwarder — supertrait requirement.
            impl #impl_generics ::wasmos_runtime_api::WitBridgeCtx for #type_ident #ty_generics
            #where_clause
            {
                fn from_value_ctx(
                    __value: ::wasmos_runtime_api::Value,
                    _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                    <Self as ::wasmos_runtime_api::WitBridge>::from_value(__value)
                }
                fn to_value_ctx(
                    &self,
                    _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                ) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Value> {
                    ::std::result::Result::Ok(
                        <Self as ::wasmos_runtime_api::WitBridge>::to_value(self)
                    )
                }
            }

            impl #impl_generics ::wasmos_runtime_api::WitBridge for #type_ident #ty_generics
            #where_clause
            {
                fn from_value(
                    __value: ::wasmos_runtime_api::Value,
                ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                    let ::wasmos_runtime_api::Value::Variant { discriminant: __disc, payload: __payload } = __value else {
                        return ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_variant_not_variant(
                                #type_name_lit,
                                &__value,
                            )
                        );
                    };
                    match __disc.as_str() {
                        #(#from_value_arms)*
                        __other => ::std::result::Result::Err(
                            ::wasmos_runtime_api::wit_enum::wit_variant_unknown_case(
                                #type_name_lit,
                                __other,
                                &[#(#expected_names),*],
                            )
                        ),
                    }
                }

                fn to_value(&self) -> ::wasmos_runtime_api::Value {
                    match self {
                        #(#to_value_arms)*
                    }
                }
            }

            impl #impl_generics ::wasmos_runtime_api::WitVariant for #type_ident #ty_generics
            #where_clause
            {}
        }
    };
    Ok(expanded)
}

/// Extract the `#[wit_case("...")]` override on a variant. Symmetric
/// to `extract_wit_variant_override` (used by WitEnum) — a distinct
/// attribute name keeps enum-variant + variant-case renames
/// visually separable on inspection.
fn extract_wit_case_override(attrs: &[Attribute]) -> syn::Result<Option<String>> {
    let mut found: Option<String> = None;
    for attr in attrs {
        if !attr.path().is_ident("wit_case") {
            continue;
        }
        if found.is_some() {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_case(\"...\")] specified more than once on the same variant",
            ));
        }
        let name: LitStr = match &attr.meta {
            Meta::List(list) => syn::parse2(list.tokens.clone()).map_err(|e| {
                syn::Error::new(
                    list.span(),
                    format!("#[wit_case(...)] expected a string literal: {e}"),
                )
            })?,
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => s.clone(),
                _ => {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "#[wit_case = \"...\"] expected a string literal",
                    ));
                }
            },
            Meta::Path(_) => {
                return Err(syn::Error::new_spanned(
                    attr,
                    "#[wit_case] requires a value: use \
                     #[wit_case(\"name\")] or #[wit_case = \"name\"]",
                ));
            }
        };
        found = Some(name.value());
    }
    Ok(found)
}

/// `#[derive(HostResourceType)]` — proc-macro derive that
/// implements [`wasmos_runtime_api::HostResourceType`] for a Rust
/// marker type (Phase 6.7.e). Wires the type to a specific
/// `(WIT interface, WIT resource-name)` pair so
/// `#[host_iface]`-annotated methods can accept + return
/// `Resource<T>` typed handles.
///
/// ## Attribute
///
/// Exactly one `#[wit_resource(interface = "...", name = "...")]`
/// attribute is required on the derive target. Both keys are
/// mandatory — a WIT resource name only makes sense inside a
/// specific interface, and vice versa; there's no useful default.
///
/// ## Example
///
/// ```rust,ignore
/// use wasmos_runtime_api::HostResourceType;
///
/// #[derive(HostResourceType)]
/// #[wit_resource(interface = "duckdb:extension/runtime",
///                name = "scalar-callback")]
/// pub struct ScalarCallback;
///
/// // Now:
/// //   ctx.new_typed_resource::<ScalarCallback>(rep)
/// // works, and #[host_iface] methods can declare
/// //   async fn foo(&self, ctx: ..., cb: Resource<ScalarCallback>)
/// //     -> RuntimeResult<Resource<ScalarCallback>>
/// // with the classifier emitting the ctx-mediated lift/lower
/// // automatically.
/// ```
///
/// ## Shape rejections
///
/// The derive is intentionally shape-permissive on its target —
/// any Rust type (struct, enum, tuple struct, whatever) may carry
/// it, because the type is only used as a phantom marker inside
/// `Resource<T>`. The one rule is the `#[wit_resource]` attribute
/// must be present with both keys.
#[proc_macro_derive(HostResourceType, attributes(wit_resource))]
pub fn derive_host_resource_type(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_host_resource_type(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_host_resource_type(input: DeriveInput) -> syn::Result<TokenStream2> {
    let type_ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let (interface, name) = extract_wit_resource_attr(&input.attrs)?.ok_or_else(|| {
        syn::Error::new_spanned(
            &input.ident,
            "#[derive(HostResourceType)] requires a \
                 `#[wit_resource(interface = \"…\", name = \"…\")]` attribute \
                 identifying which WIT interface + resource-name this Rust marker \
                 represents.",
        )
    })?;

    let expanded = quote! {
        impl #impl_generics ::wasmos_runtime_api::HostResourceType for #type_ident #ty_generics
        #where_clause
        {
            const INTERFACE: &'static str = #interface;
            const NAME: &'static str = #name;
        }
    };
    Ok(expanded)
}

/// Extract `interface = "..."` and `name = "..."` from a
/// `#[wit_resource(...)]` attribute list. Both keys are required;
/// duplicate keys or unknown keys are errors.
fn extract_wit_resource_attr(attrs: &[Attribute]) -> syn::Result<Option<(String, String)>> {
    let mut found: Option<(Option<String>, Option<String>)> = None;
    for attr in attrs {
        if !attr.path().is_ident("wit_resource") {
            continue;
        }
        if found.is_some() {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_resource(...)] specified more than once on the same type",
            ));
        }
        let Meta::List(list) = &attr.meta else {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_resource] must be `#[wit_resource(interface = \"...\", name = \"...\")]`",
            ));
        };
        let mut interface: Option<String> = None;
        let mut resource_name: Option<String> = None;
        let parser = syn::meta::parser(|meta| {
            if meta.path.is_ident("interface") {
                let s: LitStr = meta.value()?.parse()?;
                if interface.is_some() {
                    return Err(meta.error("`interface` specified more than once"));
                }
                interface = Some(s.value());
                Ok(())
            } else if meta.path.is_ident("name") {
                let s: LitStr = meta.value()?.parse()?;
                if resource_name.is_some() {
                    return Err(meta.error("`name` specified more than once"));
                }
                resource_name = Some(s.value());
                Ok(())
            } else {
                Err(meta.error(
                    "#[wit_resource] accepts only `interface = \"...\"` and \
                     `name = \"...\"` keys",
                ))
            }
        });
        syn::parse::Parser::parse2(parser, list.tokens.clone())?;
        found = Some((interface, resource_name));
    }
    let Some((iface, name)) = found else {
        return Ok(None);
    };
    let iface = iface.ok_or_else(|| {
        syn::Error::new(
            proc_macro2::Span::call_site(),
            "#[wit_resource] is missing the required `interface = \"...\"` key",
        )
    })?;
    let name = name.ok_or_else(|| {
        syn::Error::new(
            proc_macro2::Span::call_site(),
            "#[wit_resource] is missing the required `name = \"...\"` key",
        )
    })?;
    Ok(Some((iface, name)))
}

/// `#[derive(WitFlags)]` — proc-macro derive that implements
/// [`wasmos_runtime_api::WitBridge`] +
/// [`wasmos_runtime_api::WitFlags`] for a Rust `struct` whose
/// every field is `bool`. Maps to `Value::Flags(Vec<String>)`
/// — the strings are the WIT flag names of the fields that are
/// currently `true`.
///
/// ## Supported shape
///
/// Only named-field structs with all-bool fields. Reject:
///
///   * Tuple structs / unit structs — WIT flags have named
///     entries.
///   * Non-`bool` fields — WIT flags carry no payload; every
///     entry is on-or-off.
///   * Empty structs — no flags to bridge; drop the derive.
///   * Non-struct types.
///
/// ## Field naming
///
/// Rust `snake_case` field name → WIT `kebab-case`
/// (`can_write` → `"can-write"`). Override per-field with
/// `#[wit_flag("...")]`.
///
/// ## Example
///
/// ```rust,ignore
/// use wasmos_runtime_api::{Value, WitBridge, WitFlags};
///
/// #[derive(Debug, Default, PartialEq, WitFlags)]
/// pub struct FileMode {
///     pub read: bool,
///     pub write: bool,
///     pub execute: bool,
///     #[wit_flag("shared-lock")]
///     pub shared: bool,
/// }
///
/// let m = FileMode { read: true, write: false, execute: true, shared: true };
/// assert_eq!(
///     m.to_value(),
///     Value::Flags(vec![
///         "read".into(),
///         "execute".into(),
///         "shared-lock".into(),
///     ])
/// );
/// ```
///
/// ## Wire semantics
///
/// The order of flags in `Value::Flags` is the struct's field
/// declaration order (not the order the wire sent them). This
/// matches the WIT spec ("order is not semantically significant")
/// + gives diff-stable output for tests. Consumers who need
/// a specific wire order sort at the boundary.
///
/// Wire input containing a flag the Rust type doesn't declare
/// errors cleanly naming the offending flag + the expected set.
#[proc_macro_derive(WitFlags, attributes(wit_flag))]
pub fn derive_wit_flags(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_wit_flags(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_wit_flags(input: DeriveInput) -> syn::Result<TokenStream2> {
    let type_ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let Data::Struct(data_struct) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input,
            "#[derive(WitFlags)] is only valid on `struct` types — WIT `flags` \
             maps to a Rust struct with all-bool fields.",
        ));
    };
    let named_fields = match &data_struct.fields {
        Fields::Named(named) => &named.named,
        Fields::Unit => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "#[derive(WitFlags)] does not apply to unit structs — WIT flags \
                 have at least one named entry.",
            ));
        }
        Fields::Unnamed(_) => {
            return Err(syn::Error::new_spanned(
                &data_struct.fields,
                "#[derive(WitFlags)] does not apply to tuple structs — WIT flags \
                 have named entries. Convert to a named-field struct with \
                 `bool`-typed fields.",
            ));
        }
    };
    if named_fields.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "#[derive(WitFlags)] on an empty struct has no fields to bridge — \
             drop the derive or add fields.",
        ));
    }

    // Collect (ident, WIT name) pairs — one per field. Bool-only
    // check happens on each field's type.
    let mut fields: Vec<(&syn::Ident, String)> = Vec::with_capacity(named_fields.len());
    for field in named_fields {
        let ident = field.ident.as_ref().expect("named field has ident");
        // Enforce bool. The check compares the last path segment
        // ident to "bool" — matches the primitive shape without
        // pulling in trait resolution.
        if !type_is_bare_bool(&field.ty) {
            return Err(syn::Error::new_spanned(
                &field.ty,
                "#[derive(WitFlags)] requires every field to be `bool` — WIT \
                 flags entries carry no payload. Use `#[derive(WitRecord)]` if \
                 you need typed fields.",
            ));
        }
        let wit_name = match extract_wit_flag_override(&field.attrs)? {
            Some(explicit) => explicit,
            None => kebab_case(&ident.to_string()),
        };
        fields.push((ident, wit_name));
    }

    let type_name_lit = type_ident.to_string();

    // to_value: emit each WIT name whose field is currently true.
    // Field-declaration order → wire order (diff-stable).
    let to_value_pushes = fields.iter().map(|(ident, wit)| {
        quote! {
            if self.#ident {
                __out.push(::std::string::String::from(#wit));
            }
        }
    });

    // from_value: initialise every field false, then flip true on
    // each matching flag from the wire. Unknown flag → error.
    let from_value_flips = fields.iter().map(|(ident, wit)| {
        quote! {
            #wit => __out.#ident = true,
        }
    });
    let expected_names: Vec<&str> = fields.iter().map(|(_, wit)| wit.as_str()).collect();
    // Initialise every field to false — the "no flags set" default.
    let field_zeros = fields.iter().map(|(ident, _)| quote! { #ident: false });

    let expanded = quote! {
        // Phase 6.12 Session 3b forwarder — supertrait requirement.
        impl #impl_generics ::wasmos_runtime_api::WitBridgeCtx for #type_ident #ty_generics
        #where_clause
        {
            fn from_value_ctx(
                __value: ::wasmos_runtime_api::Value,
                _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
            ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                <Self as ::wasmos_runtime_api::WitBridge>::from_value(__value)
            }
            fn to_value_ctx(
                &self,
                _ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
            ) -> ::wasmos_runtime_api::RuntimeResult<::wasmos_runtime_api::Value> {
                ::std::result::Result::Ok(
                    <Self as ::wasmos_runtime_api::WitBridge>::to_value(self)
                )
            }
        }

        impl #impl_generics ::wasmos_runtime_api::WitBridge for #type_ident #ty_generics
        #where_clause
        {
            fn from_value(
                __value: ::wasmos_runtime_api::Value,
            ) -> ::wasmos_runtime_api::RuntimeResult<Self> {
                let ::wasmos_runtime_api::Value::Flags(__names) = __value else {
                    return ::std::result::Result::Err(
                        ::wasmos_runtime_api::wit_enum::wit_flags_not_flags(
                            #type_name_lit,
                            &__value,
                        )
                    );
                };
                let mut __out = Self { #(#field_zeros),* };
                for __n in __names {
                    match __n.as_str() {
                        #(#from_value_flips)*
                        __other => {
                            return ::std::result::Result::Err(
                                ::wasmos_runtime_api::wit_enum::wit_flags_unknown_flag(
                                    #type_name_lit,
                                    __other,
                                    &[#(#expected_names),*],
                                )
                            );
                        }
                    }
                }
                ::std::result::Result::Ok(__out)
            }
            fn to_value(&self) -> ::wasmos_runtime_api::Value {
                let mut __out: ::std::vec::Vec<::std::string::String> =
                    ::std::vec::Vec::new();
                #(#to_value_pushes)*
                ::wasmos_runtime_api::Value::Flags(__out)
            }
        }

        impl #impl_generics ::wasmos_runtime_api::WitFlags for #type_ident #ty_generics
        #where_clause
        {}
    };
    Ok(expanded)
}

/// Check that a syn::Type is a bare `bool` — matches the last
/// path segment against the identifier "bool". Bookkeeping to
/// keep the derive strict about its "all fields must be bool"
/// invariant without pulling in trait resolution.
fn type_is_bare_bool(ty: &Type) -> bool {
    let Type::Path(tp) = ty else {
        return false;
    };
    tp.path
        .segments
        .last()
        .map(|s| s.ident == "bool" && matches!(s.arguments, PathArguments::None))
        .unwrap_or(false)
}

/// Extract the `#[wit_flag("...")]` override on a struct field.
/// Symmetric to `extract_wit_field_override` for WitRecord.
fn extract_wit_flag_override(attrs: &[Attribute]) -> syn::Result<Option<String>> {
    let mut found: Option<String> = None;
    for attr in attrs {
        if !attr.path().is_ident("wit_flag") {
            continue;
        }
        if found.is_some() {
            return Err(syn::Error::new_spanned(
                attr,
                "#[wit_flag(\"...\")] specified more than once on the same field",
            ));
        }
        let name: LitStr = match &attr.meta {
            Meta::List(list) => syn::parse2(list.tokens.clone()).map_err(|e| {
                syn::Error::new(
                    list.span(),
                    format!("#[wit_flag(...)] expected a string literal: {e}"),
                )
            })?,
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => s.clone(),
                _ => {
                    return Err(syn::Error::new_spanned(
                        &nv.value,
                        "#[wit_flag = \"...\"] expected a string literal",
                    ));
                }
            },
            Meta::Path(_) => {
                return Err(syn::Error::new_spanned(
                    attr,
                    "#[wit_flag] requires a value: use \
                     #[wit_flag(\"name\")] or #[wit_flag = \"name\"]",
                ));
            }
        };
        found = Some(name.value());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snake_to_kebab_basic() {
        assert_eq!(kebab_case("resolve_by_id"), "resolve-by-id");
        assert_eq!(kebab_case("get_status"), "get-status");
    }

    #[test]
    fn single_word_untouched() {
        assert_eq!(kebab_case("bump"), "bump");
    }

    #[test]
    fn leading_underscore_survives() {
        // Rust convention: `_unused_arg`. If a fn is genuinely
        // named `_foo` (rare) the kebab form starts with `-`; the
        // WIT spec rejects that, so the consumer must use
        // #[method("...")] override. The kebab_case fn doesn't
        // second-guess the input.
        assert_eq!(kebab_case("_foo"), "-foo");
    }

    // Phase 6.7.d.1 — pascal-to-kebab for WitEnum variant naming.

    #[test]
    fn pascal_kebab_single_word() {
        assert_eq!(pascal_to_kebab("Debug"), "debug");
    }

    #[test]
    fn pascal_kebab_two_words() {
        assert_eq!(pascal_to_kebab("DebugInfo"), "debug-info");
    }

    #[test]
    fn pascal_kebab_three_words() {
        assert_eq!(pascal_to_kebab("ThreeWordVariant"), "three-word-variant");
    }

    #[test]
    fn pascal_kebab_leading_uppercase_run_treated_as_acronym() {
        // Common WIT-side rendering: `HTTPServer` → `http-server`
        // (acronym boundary detected by "prev upper + next lower").
        assert_eq!(pascal_to_kebab("HTTPServer"), "http-server");
    }

    #[test]
    fn pascal_kebab_lower_upper_digit_boundary() {
        assert_eq!(pascal_to_kebab("V2Endpoint"), "v2-endpoint");
    }

    fn classify_from_str(rust_output: &str) -> Result<ReturnShape, String> {
        let output: syn::ReturnType = syn::parse_str(rust_output)
            .unwrap_or_else(|e| panic!("test wrote invalid return type {rust_output:?}: {e}"));
        classify_return(&output)
    }

    fn assert_matches(shape: &ReturnShape, predicate: impl Fn(&ReturnShape) -> bool, label: &str) {
        assert!(predicate(shape), "expected {label}, got {shape:?}");
    }

    #[test]
    fn classify_passthrough_vec_value() {
        assert_matches(
            &classify_from_str("-> RuntimeResult<Vec<Value>>").unwrap(),
            |s| matches!(s, ReturnShape::Passthrough),
            "Passthrough",
        );
        assert_matches(
            &classify_from_str("-> Result<Vec<Value>, RuntimeError>").unwrap(),
            |s| matches!(s, ReturnShape::Passthrough),
            "Passthrough (path-qualified)",
        );
    }

    #[test]
    fn classify_unit() {
        assert_matches(
            &classify_from_str("-> RuntimeResult<()>").unwrap(),
            |s| matches!(s, ReturnShape::Unit),
            "Unit",
        );
    }

    #[test]
    fn classify_value() {
        assert_matches(
            &classify_from_str("-> RuntimeResult<Value>").unwrap(),
            |s| matches!(s, ReturnShape::Value),
            "Value",
        );
    }

    #[test]
    fn classify_all_supported_primitives() {
        for (rust_ty, variant) in [
            ("bool", "Bool"),
            ("i8", "S8"),
            ("i16", "S16"),
            ("i32", "S32"),
            ("i64", "S64"),
            ("u8", "U8"),
            ("u16", "U16"),
            ("u32", "U32"),
            ("u64", "U64"),
            ("f32", "F32"),
            ("f64", "F64"),
            ("char", "Char"),
            ("String", "String"),
        ] {
            let source = format!("-> RuntimeResult<{rust_ty}>");
            let shape = classify_from_str(&source).unwrap();
            assert!(
                matches!(&shape, ReturnShape::Primitive(v) if *v == variant),
                "primitive {rust_ty:?} did not map to Value::{variant}, got {shape:?}"
            );
        }
    }

    #[test]
    fn classify_bare_return_type_rejected() {
        let err = classify_from_str("").unwrap_err();
        assert!(err.contains("RuntimeResult"), "err: {err}");
    }

    #[test]
    fn classify_wrong_outer_type_rejected() {
        let err = classify_from_str("-> Option<u32>").unwrap_err();
        assert!(
            err.contains("Option") || err.contains("RuntimeResult"),
            "err: {err}"
        );
    }

    #[test]
    fn classify_vec_of_custom_routes_through_wit_bridge_ctx() {
        // Phase 6.12 Session 3c — Vec<T> for a custom T now classifies
        // as `VecOfCustom`, routed through `WitBridgeCtx` at codegen
        // time. The previous "Vec<CustomType> rejected" contract was
        // lifted by the classifier extension.
        let out = classify_from_str("-> RuntimeResult<Vec<MyType>>").expect("classifies");
        assert!(
            matches!(out, ReturnShape::VecOfCustom(_)),
            "expected VecOfCustom, got {out:?}"
        );
    }

    #[test]
    fn classify_unknown_type_falls_through_to_custom_wit_enum() {
        // Phase 6.7.d.1 — an unknown type name is treated as
        // `Custom(TokenStream)` and the codegen emits a WitEnum
        // trait-qualified call; failure to impl WitEnum is a
        // rustc-side error at the generated call site.
        let shape = classify_from_str("-> RuntimeResult<MyCustomType>").unwrap();
        assert!(
            matches!(shape, ReturnShape::Custom(_)),
            "expected Custom for unknown type, got {shape:?}"
        );
    }

    #[test]
    fn classify_non_empty_tuple_rejected() {
        let err = classify_from_str("-> RuntimeResult<(u32, u32)>").unwrap_err();
        assert!(
            err.contains("tuple") || err.contains("Vec<Value>"),
            "err: {err}"
        );
    }

    // Phase 6.7.c — container classifier tests.

    #[test]
    fn classify_option_value() {
        assert_matches(
            &classify_from_str("-> RuntimeResult<Option<Value>>").unwrap(),
            |s| matches!(s, ReturnShape::OptionValue),
            "OptionValue",
        );
    }

    #[test]
    fn classify_option_primitives_all_supported() {
        for (rust_ty, variant) in [
            ("bool", "Bool"),
            ("u32", "U32"),
            ("i64", "S64"),
            ("String", "String"),
        ] {
            let source = format!("-> RuntimeResult<Option<{rust_ty}>>");
            let shape = classify_from_str(&source).unwrap();
            assert!(
                matches!(&shape, ReturnShape::OptionPrimitive(v) if *v == variant),
                "Option<{rust_ty}> did not map to OptionPrimitive({variant}), got {shape:?}"
            );
        }
    }

    #[test]
    fn classify_vec_u8_is_bytes_not_list() {
        assert_matches(
            &classify_from_str("-> RuntimeResult<Vec<u8>>").unwrap(),
            |s| matches!(s, ReturnShape::Bytes),
            "Bytes (Vec<u8> must short-circuit, not fall through to VecOfPrimitive(U8))",
        );
    }

    #[test]
    fn classify_vec_of_primitive_variants() {
        for (rust_ty, variant) in [
            ("u32", "U32"),
            ("i64", "S64"),
            ("String", "String"),
            ("bool", "Bool"),
        ] {
            let source = format!("-> RuntimeResult<Vec<{rust_ty}>>");
            let shape = classify_from_str(&source).unwrap();
            assert!(
                matches!(&shape, ReturnShape::VecOfPrimitive(v) if *v == variant),
                "Vec<{rust_ty}> did not map to VecOfPrimitive({variant}), got {shape:?}"
            );
        }
    }

    #[test]
    fn classify_vec_value_still_passthrough() {
        assert_matches(
            &classify_from_str("-> RuntimeResult<Vec<Value>>").unwrap(),
            |s| matches!(s, ReturnShape::Passthrough),
            "Passthrough (Phase 6.7.a Vec<Value> compat)",
        );
    }

    #[test]
    fn classify_option_of_vec_of_primitive_routes_through_wit_bridge_ctx() {
        // Phase 6.12 Session 3c — nested containers with a primitive
        // leaf classify as `OptionCustom(TokenStream)` and route
        // through the `WitBridgeCtx` container impls (Option<T> and
        // Vec<T> both satisfy WitBridgeCtx when T does). The previous
        // "nested containers rejected" contract was lifted.
        let out = classify_from_str("-> RuntimeResult<Option<Vec<u32>>>").expect("classifies");
        assert!(
            matches!(out, ReturnShape::OptionCustom(_)),
            "expected OptionCustom, got {out:?}"
        );
    }

    #[test]
    fn classify_option_of_custom_routes_through_wit_bridge_ctx() {
        // Phase 6.12 Session 3c — Option<T> for a custom T now
        // classifies as `OptionCustom`, routed through
        // `WitBridgeCtx`. The previous "Option<CustomType> rejected"
        // contract was lifted alongside `VecOfCustom`.
        let out = classify_from_str("-> RuntimeResult<Option<MyType>>").expect("classifies");
        assert!(
            matches!(out, ReturnShape::OptionCustom(_)),
            "expected OptionCustom, got {out:?}"
        );
    }
}
