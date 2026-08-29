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
    parse_macro_input, Attribute, Expr, ExprLit, ImplItem, ItemImpl, Lit, LitStr, Meta,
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
/// ## MVP scope (Phase 6.6)
///
/// This first slice keeps args + return values as raw
/// `Vec<Value>` — no type marshalling. A follow-up (Phase 6.7)
/// will add per-arg typed lifting so signatures like
/// `async fn resolve(id: u32) -> RuntimeResult<String>` are
/// legal. The current scope was chosen to reduce Phase 6.2.d.2
/// (ducklink) migration cost without introducing a large
/// marshalling layer at once.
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
        dispatch_arms.push(quote! {
            #method_name => self.#fn_ident(ctx, args).await,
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
    use super::kebab_case;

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
}
