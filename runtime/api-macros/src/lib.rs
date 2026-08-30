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

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::spanned::Spanned;
use syn::{
    parse_macro_input, Attribute, Expr, ExprLit, GenericArgument, ImplItem, ItemImpl, Lit, LitStr,
    Meta, PathArguments, ReturnType, Type,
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
/// ## Supported return types (Phase 6.7.a)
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
///
/// Anything else (custom types, tuples, references) surfaces as a
/// clean compile error naming the offending type. Fall back to
/// `RuntimeResult<Vec<Value>>` for shapes not yet auto-wrappable.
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
/// Supported arg types: `Value` and primitives (`bool`, `i8`-`i64`,
/// `u8`-`u64`, `f32`, `f64`, `char`, `String`). Anything else
/// (references, custom types, `Vec<T>` in a multi-arg sig) is
/// a compile error naming the offending type.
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
pub fn host_iface(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as ItemImpl);

    match expand_host_iface(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Core expansion. Split from the entry point so the parse-error
/// path can surface a syn::Error via `to_compile_error()` without
/// leaving the parsed `ItemImpl` behind.
fn expand_host_iface(input: ItemImpl) -> syn::Result<TokenStream2> {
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
    // Generics on the impl block are out of MVP scope. Reject
    // clearly rather than silently producing wrong code.
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "#[host_iface] MVP does not support generic impl blocks. \
             Move the generic to an associated fn or open a Phase 6.7 \
             follow-up if this shape blocks a migration.",
        ));
    }

    let self_ty = &input.self_ty;

    // Walk items, keep them all in the output as-is, but also
    // collect (registered_name, fn_name) for methods that opt in.
    let mut dispatch_arms: Vec<TokenStream2> = Vec::new();
    let mut arm_names: Vec<String> = Vec::new();

    for item in &input.items {
        let ImplItem::Fn(fn_item) = item else { continue };
        // A method opts in if it is `async fn` and either (a)
        // carries `#[method("...")]` OR (b) its signature matches
        // the auto-derivation shape. Sync fns never opt in.
        if fn_item.sig.asyncness.is_none() {
            // A sync fn with a #[method("...")] is user error —
            // surface as a compile error rather than silently drop.
            if let Some(attr) = fn_item.attrs.iter().find(|a| a.path().is_ident("method")) {
                return Err(syn::Error::new_spanned(
                    attr,
                    "#[method(\"...\")] requires the fn to be `async` — \
                     HostCall::call is async.",
                ));
            }
            continue;
        }

        let method_name = match extract_method_override(&fn_item.attrs)? {
            Some(explicit) => explicit,
            None => kebab_case(&fn_item.sig.ident.to_string()),
        };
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
        dispatch_arms.push(quote! {
            #method_name => {
                #preamble
                let __result = self.#fn_ident(ctx, #call_args).await;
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

    let expanded = quote! {
        #cleaned

        #[::async_trait::async_trait]
        impl ::wasmos_runtime_api::HostCall for #self_ty {
            async fn call(
                &self,
                ctx: &mut ::wasmos_runtime_api::HostCallContext<'_>,
                method: &str,
                args: ::std::vec::Vec<::wasmos_runtime_api::Value>,
            ) -> ::wasmos_runtime_api::RuntimeResult<
                ::std::vec::Vec<::wasmos_runtime_api::Value>,
            > {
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
            }
        }
    };

    Ok(expanded)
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
                syn::Error::new(list.span(), format!("#[method(...)] expected a string literal: {e}"))
            })?,
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) => s.clone(),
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
/// only inspects the T inside `RuntimeResult<T>` (equivalently
/// `Result<T, RuntimeError>`); anything more elaborate (nested
/// containers, custom types) is out of scope until Phase 6.7.b.
#[derive(Debug, Clone, PartialEq, Eq)]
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

    // `Vec<Value>` — passthrough.
    if name == "Vec" {
        if let PathArguments::AngleBracketed(a) = &last.arguments {
            if let Some(GenericArgument::Type(Type::Path(inner))) = a.args.first() {
                if inner
                    .path
                    .segments
                    .last()
                    .map(|s| s.ident == "Value")
                    .unwrap_or(false)
                {
                    return Ok(ReturnShape::Passthrough);
                }
            }
        }
        return Err(
            "#[host_iface]: `Vec<T>` return with T != `Value` is not supported. Return \
             `Vec<Value>` for multi-value results, or a single `Value` / primitive for \
             single-value results"
                .to_string(),
        );
    }

    // `Value` — single-result wrap.
    if name == "Value" {
        return Ok(ReturnShape::Value);
    }

    // Primitives that map 1:1 to a Value variant.
    let variant = match name.as_str() {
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
    };
    if let Some(v) = variant {
        return Ok(ReturnShape::Primitive(v));
    }

    Err(format!(
        "#[host_iface]: return type `RuntimeResult<{name}>` is not auto-wrappable. \
         Supported shapes: Vec<Value> (passthrough), (), Value, and primitives \
         (bool, i8-i64, u8-u64, f32, f64, char, String). Wrap manually into \
         Vec<Value> for other types until Phase 6.7.b lands typed marshalling."
    ))
}

/// Categorised shape of a fn arg (Phase 6.7.b). Analogous to
/// [`ReturnShape`] but for the input direction. Note: the legacy
/// `Vec<Value>` passthrough is short-circuited before this enum is
/// consulted (see [`build_arg_lifts`]) — a `Vec<Value>` arg in the
/// wrong position is caught by [`classify_arg_type`] as an error.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ArgShape {
    /// `Value` — one positional Value moved out of `args`.
    Value,
    /// A primitive mapped to a `Value` variant (same set as
    /// [`ReturnShape::Primitive`]). The associated string is the
    /// variant name.
    Primitive(&'static str),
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

    if name == "Vec" {
        // A Vec arg in a multi-arg sig is not passthrough (that's
        // handled earlier) and there is no typed-lift for
        // Vec<T> yet.
        return Err(
            "#[host_iface]: `Vec<T>` args are only supported as the SOLE arg (Phase 6.6 \
             passthrough shape). Split into individual positional args for typed lifting."
                .to_string(),
        );
    }

    if name == "Value" {
        return Ok(ArgShape::Value);
    }

    let variant = match name.as_str() {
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
    };
    if let Some(v) = variant {
        return Ok(ArgShape::Primitive(v));
    }
    Err(format!(
        "#[host_iface]: arg type `{name}` is not auto-liftable. Supported: Value and \
         primitives (bool, i8-i64, u8-u64, f32, f64, char, String). Fall back to a \
         single `Vec<Value>` arg for shapes not yet auto-lifted."
    ))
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
            let mismatch_msg = format!(
                "method \"{method_name}\" arg {index}: expected Value::{variant}, got "
            );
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

    fn classify_from_str(rust_output: &str) -> Result<ReturnShape, String> {
        let output: syn::ReturnType = syn::parse_str(rust_output)
            .unwrap_or_else(|e| panic!("test wrote invalid return type {rust_output:?}: {e}"));
        classify_return(&output)
    }

    #[test]
    fn classify_passthrough_vec_value() {
        assert_eq!(
            classify_from_str("-> RuntimeResult<Vec<Value>>").unwrap(),
            ReturnShape::Passthrough
        );
        // Path-qualified form is also OK.
        assert_eq!(
            classify_from_str("-> Result<Vec<Value>, RuntimeError>").unwrap(),
            ReturnShape::Passthrough
        );
    }

    #[test]
    fn classify_unit() {
        assert_eq!(
            classify_from_str("-> RuntimeResult<()>").unwrap(),
            ReturnShape::Unit
        );
    }

    #[test]
    fn classify_value() {
        assert_eq!(
            classify_from_str("-> RuntimeResult<Value>").unwrap(),
            ReturnShape::Value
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
            assert_eq!(
                classify_from_str(&source).unwrap(),
                ReturnShape::Primitive(variant),
                "primitive {rust_ty:?} did not map to Value::{variant}"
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
        assert!(err.contains("Option") || err.contains("RuntimeResult"), "err: {err}");
    }

    #[test]
    fn classify_vec_of_non_value_rejected() {
        let err = classify_from_str("-> RuntimeResult<Vec<u32>>").unwrap_err();
        assert!(err.contains("Vec<T>") || err.contains("Vec<Value>"), "err: {err}");
    }

    #[test]
    fn classify_unknown_primitive_rejected() {
        let err = classify_from_str("-> RuntimeResult<MyCustomType>").unwrap_err();
        assert!(err.contains("MyCustomType"), "err: {err}");
    }

    #[test]
    fn classify_non_empty_tuple_rejected() {
        let err = classify_from_str("-> RuntimeResult<(u32, u32)>").unwrap_err();
        assert!(err.contains("tuple") || err.contains("Vec<Value>"), "err: {err}");
    }
}
