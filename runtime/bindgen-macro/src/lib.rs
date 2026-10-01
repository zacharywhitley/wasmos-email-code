//! Proc-macro façade over `wasmos-runtime-bindgen`.
//!
//! Consumers write:
//!
//! ```ignore
//! use wasmos_runtime_bindgen_macro::bindgen;
//!
//! bindgen!({
//!     path: "wit",
//!     world: "demo-world",
//! });
//! ```
//!
//! …and the macro reads the WIT at `wit/`, resolves the
//! `demo-world` world, invokes the codegen library, and
//! injects the emitted Rust code inline.
//!
//! ## Syntax
//!
//! - `path: "..."` — path to the WIT file or directory,
//!   relative to `CARGO_MANIFEST_DIR`.
//! - `world: "..."` — name of the world to generate for
//!   inside the pushed WIT package.
//!
//! Missing `path` defaults to `"wit"`; missing `world` errors
//! out (the emitter needs a world to walk).
//!
//! ## Generated code
//!
//! Whatever `wasmos_runtime_bindgen::Bindgen::generate()`
//! produces for that world — see the arc plan doc
//! (`docs/design/runtime-abstraction/wasmos-bindgen-arc.md`)
//! for the shape.
//!
//! ## Error handling
//!
//! Macro-time errors surface as `compile_error!` invocations
//! at the macro call site so consumers see the real cause.
//! No `unwrap()` — every failure has a diagnostic.

use proc_macro::TokenStream;

use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{LitStr, Token, parse_macro_input};

/// Parse the macro input — a brace-delimited comma-separated
/// list of `key: value` pairs.
struct BindgenInput {
    path: Option<LitStr>,
    world: Option<LitStr>,
}

impl Parse for BindgenInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let content;
        syn::braced!(content in input);

        let mut path = None;
        let mut world = None;

        while !content.is_empty() {
            let key: syn::Ident = content.parse()?;
            content.parse::<Token![:]>()?;
            let value: LitStr = content.parse()?;

            match key.to_string().as_str() {
                "path" => path = Some(value),
                "world" => world = Some(value),
                other => {
                    return Err(syn::Error::new_spanned(
                        key,
                        format!("bindgen!: unknown key `{other}` (expected `path` or `world`)"),
                    ));
                }
            }

            // Optional trailing comma.
            if !content.is_empty() {
                content.parse::<Token![,]>()?;
            }
        }

        Ok(BindgenInput { path, world })
    }
}

/// The primary macro. See the module docs for usage.
#[proc_macro]
pub fn bindgen(input: TokenStream) -> TokenStream {
    let args = parse_macro_input!(input as BindgenInput);

    // Resolve WIT path relative to the consumer's manifest
    // dir. Defaulting to `wit/` matches wasmtime's bindgen.
    let path_str = args
        .path
        .as_ref()
        .map(LitStr::value)
        .unwrap_or_else(|| "wit".to_string());
    let world_name = match &args.world {
        Some(w) => w.value(),
        None => {
            return compile_error(
                proc_macro2::Span::call_site(),
                "bindgen!: `world` key is required",
            );
        }
    };

    let manifest_dir = match std::env::var("CARGO_MANIFEST_DIR") {
        Ok(v) => std::path::PathBuf::from(v),
        Err(_) => {
            return compile_error(
                proc_macro2::Span::call_site(),
                "bindgen!: CARGO_MANIFEST_DIR not set (invocation outside cargo build?)",
            );
        }
    };
    let wit_path = manifest_dir.join(&path_str);

    // Parse + resolve WIT.
    let mut resolve = wit_parser::Resolve::default();
    let push_result: Result<(), String> = if wit_path.is_dir() {
        resolve
            .push_dir(&wit_path)
            .map(|_| ())
            .map_err(|e| format!("{e}"))
    } else {
        match std::fs::read_to_string(&wit_path) {
            Ok(src) => resolve
                .push_str(&wit_path, &src)
                .map(|_| ())
                .map_err(|e| format!("{e}")),
            Err(e) => Err(format!("{e}")),
        }
    };

    if let Err(e) = push_result {
        return compile_error(
            proc_macro2::Span::call_site(),
            format!("bindgen!: parse WIT at {}: {e}", wit_path.display()),
        );
    }

    // Find the named world.
    let world_id = resolve
        .worlds
        .iter()
        .find(|(_, w)| w.name == world_name)
        .map(|(id, _)| id);
    let world_id = match world_id {
        Some(id) => id,
        None => {
            let available: Vec<&str> = resolve
                .worlds
                .iter()
                .map(|(_, w)| w.name.as_str())
                .collect();
            return compile_error(
                proc_macro2::Span::call_site(),
                format!("bindgen!: world `{world_name}` not found (available: {available:?})"),
            );
        }
    };

    // Generate.
    let generated = match wasmos_runtime_bindgen::Bindgen::new(&resolve, world_id).generate() {
        Ok(s) => s,
        Err(e) => {
            return compile_error(
                proc_macro2::Span::call_site(),
                format!("bindgen!: codegen error: {e}"),
            );
        }
    };

    // Parse the generated source as a token stream and return
    // it. If it fails to parse, surface the error at the macro
    // site — that's a bindgen bug worth surfacing.
    match generated.parse::<proc_macro2::TokenStream>() {
        Ok(tokens) => tokens.into(),
        Err(e) => compile_error(
            proc_macro2::Span::call_site(),
            format!("bindgen!: generated code failed to tokenize: {e}"),
        ),
    }
}

/// Emit a `compile_error!(..)` at the given span.
fn compile_error(span: proc_macro2::Span, msg: impl Into<String>) -> TokenStream {
    let msg = msg.into();
    let ts = quote::quote_spanned! { span => ::core::compile_error!(#msg); };
    let _ = quote! {}; // silence unused-import
    ts.into()
}
