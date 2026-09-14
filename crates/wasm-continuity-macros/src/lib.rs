//! Ergonomics macros for `wasm-continuity` workloads.
//!
//! This crate provides two attribute macros — [`continuity_workload`] and
//! [`continuity_mutation`] — whose combined effect is to shrink the
//! workload-side ceremony of authoring against the substrate to something
//! close to just the workload's own data and mutation shapes.
//!
//! ## What each macro does, at a glance
//!
//! * [`continuity_workload`] (with e.g. `encoding = postcard, effects = none`)
//!   on a plain `#[derive(Serialize, Deserialize, …)]` data struct generates:
//!   - an inherent `snapshot_state(&self) -> LogicalState` that encodes
//!     the workload with the declared encoding;
//!   - an inherent `hydrate(state: &LogicalState) -> Result<Self,
//!     WorkloadDecodeError>` that refuses a mismatched encoding tag up
//!     front and then decodes;
//!   - an implementation of `wasm_continuity::Snapshotable` that agrees
//!     with the inherent methods and returns a stable
//!     `wasm_continuity::ComponentIdentity` on every call;
//!   - a `pub fn component_identity() -> ComponentIdentity` free helper
//!     matching the convention of the hand-rolled example workloads.
//!
//! * [`continuity_mutation`] on a `pub fn foo(&mut self, …)` inside an
//!   `impl` block rewrites the method to:
//!   - accept a `&wasm_continuity_fencing::FenceGuard` immediately after
//!     `&mut self`;
//!   - call `fence.verify_active()?` before touching workload state;
//!   - append `self.dirty = true;` unless the attribute opted out with
//!     `#[continuity_mutation(no_dirty)]`;
//!   - lift the return type into
//!     `Result<T, wasm_continuity_fencing::MutationError>` (with `T` the
//!     original return type or `()` for a body-only fn).
//!
//! Together with `wasm_continuity_driver::Substrate::checkpoint`, a
//! previously ~300-line workload rewrites to ~50 lines that declare shape
//! rather than plumbing.
//!
//! ## Assumptions the generated code makes
//!
//! * The workload crate depends on `wasm-continuity`,
//!   `wasm-continuity-fencing`, and — depending on the declared encoding —
//!   either the `postcard` (`encoding = postcard`) or `serde_json`
//!   (`encoding = json`) crate. The macro emits fully qualified paths so
//!   nothing has to be brought into scope at the call site.
//! * The struct derives `serde::Serialize` and `serde::Deserialize` —
//!   both required to encode / decode the workload. The macro does not
//!   add the derive itself so users keep control of any extra derives
//!   (`Clone`, `Debug`, `PartialEq`, `Default`, …).

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    parse_macro_input, Error, Expr, ExprLit, ExprPath, FnArg, ImplItemFn, ItemStruct, Lit, LitInt,
    LitStr, Meta, Path, ReturnType, Token, Type,
};

// ---------------------------------------------------------------------
// #[continuity_workload]
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Postcard,
    Json,
}

impl Encoding {
    fn variant_ident(self) -> proc_macro2::Ident {
        proc_macro2::Ident::new(
            match self {
                Self::Postcard => "Postcard",
                Self::Json => "Json",
            },
            Span::call_site(),
        )
    }

    fn encode_fn(self) -> TokenStream2 {
        match self {
            Self::Postcard => quote! { ::postcard::to_stdvec },
            Self::Json => quote! { ::serde_json::to_vec },
        }
    }

    fn decode_fn(self) -> TokenStream2 {
        match self {
            Self::Postcard => quote! { ::postcard::from_bytes },
            Self::Json => quote! { ::serde_json::from_slice },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EffectsMode {
    None,
}

/// One migration entry from a `migrate_from(OldType => fn_name)` attribute.
///
/// Both are stored as syn::Path so the macro can splice them into
/// generated code without knowing how they're resolved — the user may
/// reach `OldType` from any module path they like.
struct MigrateFrom {
    from_type: Path,
    from_version: u32,
    handler: Path,
}

struct WorkloadArgs {
    encoding: Encoding,
    effects: EffectsMode,
    identity: Option<String>,
    version: u32,
    migrations: Vec<MigrateFrom>,
}

impl Default for WorkloadArgs {
    fn default() -> Self {
        Self {
            encoding: Encoding::Postcard,
            effects: EffectsMode::None,
            identity: None,
            version: 1,
            migrations: Vec::new(),
        }
    }
}

fn expr_as_bare_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Path(ExprPath { path, .. }) if path.get_ident().is_some() => {
            Some(path.get_ident().unwrap().to_string())
        }
        Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) => Some(s.value()),
        _ => None,
    }
}

fn expr_as_string(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) => Some(s.value()),
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
fn parse_workload_args(attr: TokenStream) -> syn::Result<WorkloadArgs> {
    let mut out = WorkloadArgs::default();
    if attr.is_empty() {
        return Ok(out);
    }
    let parser = Punctuated::<Meta, Token![,]>::parse_terminated;
    let metas = parser.parse(attr)?;
    for meta in metas {
        match meta {
            Meta::NameValue(nv) => {
                let Some(key) = nv.path.get_ident() else {
                    return Err(Error::new(
                        nv.path.span(),
                        "attribute key must be a bare identifier",
                    ));
                };
                let key_name = key.to_string();
                match key_name.as_str() {
                    "encoding" => {
                        let ident = expr_as_bare_ident(&nv.value).ok_or_else(|| {
                            Error::new(
                                nv.value.span(),
                                "encoding must be a bare identifier or string literal (`postcard` | `json`)",
                            )
                        })?;
                        out.encoding = match ident.as_str() {
                            "postcard" => Encoding::Postcard,
                            "json" => Encoding::Json,
                            other => {
                                return Err(Error::new(
                                    nv.value.span(),
                                    format!("unsupported encoding `{other}`; expected `postcard` or `json`"),
                                ));
                            }
                        };
                    }
                    "effects" => {
                        let ident = expr_as_bare_ident(&nv.value).ok_or_else(|| {
                            Error::new(
                                nv.value.span(),
                                "effects must be a bare identifier (`none`)",
                            )
                        })?;
                        match ident.as_str() {
                            "none" => out.effects = EffectsMode::None,
                            "declared" => {
                                return Err(Error::new(
                                    nv.value.span(),
                                    "`effects = declared` is a documented follow-up — the MVP only supports `effects = none`. \
                                     Workloads with effects should keep hand-rolling `snapshot_for_freeze` for now.",
                                ));
                            }
                            other => {
                                return Err(Error::new(
                                    nv.value.span(),
                                    format!("unsupported effects mode `{other}`; expected `none`"),
                                ));
                            }
                        }
                    }
                    "identity" => {
                        out.identity = Some(expr_as_string(&nv.value).ok_or_else(|| {
                            Error::new(nv.value.span(), "identity must be a string literal")
                        })?);
                    }
                    "version" => {
                        let v = expr_as_u32(&nv.value).ok_or_else(|| {
                            Error::new(
                                nv.value.span(),
                                "version must be a non-negative integer literal (e.g. `version = 2`)",
                            )
                        })?;
                        if v == 0 {
                            return Err(Error::new(
                                nv.value.span(),
                                "version = 0 is reserved; workload versions start at 1",
                            ));
                        }
                        out.version = v;
                    }
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown attribute key `{other}` — supported keys are \
                                 `encoding`, `effects`, `identity`, `version`, `migrate_from`"
                            ),
                        ));
                    }
                }
            }
            Meta::List(list) => {
                // The only recognised list-shape attribute today is
                // `migrate_from(from_version, FromType, migration_fn)`.
                // Positional to sidestep the syn 2 friction of mixing
                // `=` and `=>` tokens inside a single Meta.
                if !list.path.is_ident("migrate_from") {
                    return Err(Error::new(
                        list.span(),
                        "unknown attribute list — only `migrate_from(from_version, FromType, migration_fn)` is recognised",
                    ));
                }
                let migration = parse_migrate_from_body(&list)?;
                out.migrations.push(migration);
            }
            other @ Meta::Path(_) => {
                return Err(Error::new(
                    other.span(),
                    "expected `key = value` (e.g. `version = 2`) or `migrate_from(v, FromType, migration_fn)`",
                ));
            }
        }
    }

    // Detect duplicate from_version entries — they would silently mask
    // each other in the generated `match state.version` arm and are
    // almost certainly a user typo.
    let mut seen = std::collections::BTreeSet::new();
    for m in &out.migrations {
        if !seen.insert(m.from_version) {
            return Err(Error::new(
                Span::call_site(),
                format!(
                    "duplicate `migrate_from` entry for version {} — each source version needs exactly one transform",
                    m.from_version
                ),
            ));
        }
        if m.from_version >= out.version {
            return Err(Error::new(
                Span::call_site(),
                format!(
                    "`migrate_from` from_version {} must be strictly less than current `version` {} — down-migrations are not supported",
                    m.from_version, out.version
                ),
            ));
        }
    }
    Ok(out)
}

fn expr_as_u32(expr: &Expr) -> Option<u32> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Int(int), ..
        }) => int.base10_parse::<u32>().ok(),
        _ => None,
    }
}

fn parse_migrate_from_body(meta: &syn::MetaList) -> syn::Result<MigrateFrom> {
    // Body is a comma-separated list of exactly three items:
    // (from_version: LitInt, FromType: Path, migration_fn: Path).
    let parser = Punctuated::<MigrateFromItem, Token![,]>::parse_terminated;
    let items: Vec<MigrateFromItem> = parser.parse2(meta.tokens.clone())?.into_iter().collect();
    if items.len() != 3 {
        return Err(Error::new(
            meta.span(),
            format!(
                "`migrate_from` expects exactly three positional arguments \
                 (from_version, FromType, migration_fn); got {}",
                items.len()
            ),
        ));
    }
    let mut iter = items.into_iter();
    let from_version = match iter.next().unwrap() {
        MigrateFromItem::Int(int_lit) => int_lit.base10_parse::<u32>().map_err(|e| {
            Error::new(
                int_lit.span(),
                format!("first `migrate_from` argument must be a u32 version literal: {e}"),
            )
        })?,
        MigrateFromItem::Path(path) => {
            return Err(Error::new(
                path.span(),
                "first `migrate_from` argument must be an integer version literal (e.g. `1`)",
            ));
        }
    };
    let from_type = match iter.next().unwrap() {
        MigrateFromItem::Path(path) => path,
        MigrateFromItem::Int(int_lit) => {
            return Err(Error::new(
                int_lit.span(),
                "second `migrate_from` argument must be a type path (e.g. `FormV1`)",
            ));
        }
    };
    let handler = match iter.next().unwrap() {
        MigrateFromItem::Path(path) => path,
        MigrateFromItem::Int(int_lit) => {
            return Err(Error::new(
                int_lit.span(),
                "third `migrate_from` argument must be a function path (e.g. `migrate_v1_to_v2`)",
            ));
        }
    };
    if from_version == 0 {
        return Err(Error::new(
            meta.span(),
            "`migrate_from` from_version must be >= 1",
        ));
    }
    Ok(MigrateFrom {
        from_type,
        from_version,
        handler,
    })
}

/// Helper to parse a single element in a `migrate_from(...)` positional
/// argument list. Kept private because the shape is a private
/// implementation detail of the attribute parser.
enum MigrateFromItem {
    Int(LitInt),
    Path(Path),
}

impl Parse for MigrateFromItem {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(LitInt) {
            let lit: LitInt = input.parse()?;
            Ok(Self::Int(lit))
        } else {
            let path: Path = input.parse()?;
            Ok(Self::Path(path))
        }
    }
}

/// Declare a struct as a `wasm-continuity` workload.
///
/// Applied to a plain data struct that already derives
/// `serde::Serialize` and `serde::Deserialize`. Emits an implementation
/// of `wasm_continuity::Snapshotable` plus matching inherent
/// `snapshot_state` / `hydrate` methods and a `component_identity()`
/// free function, so the workload can be handed to
/// `substrate.checkpoint(&fence, &form)` with no additional plumbing.
///
/// # Attribute keys
///
/// * `encoding = postcard | json` — how `snapshot_state` encodes and
///   `hydrate` decodes the workload. `postcard` is the default because
///   it produces smaller envelopes and round-trips typed structs
///   faithfully; `json` is the human-inspectable alternative.
/// * `effects = none` — the only supported variant in the MVP. A
///   workload with real effects (KV, HTTP, timers) is not yet a good
///   fit for the macro layer and should keep hand-rolling its
///   `snapshot_for_freeze`. `effects = declared` is a documented
///   follow-up and errors informatively today.
/// * `identity = "some-stable-name"` — the `ComponentIdentity::name`
///   the generated `workload_identity()` returns. Defaults to the
///   struct's own name. Version is fixed at `"0.1.0"` and the digest is
///   derived by hashing the identity name — a workload that has to
///   pin to a specific compiled component binary should implement
///   `Snapshotable` by hand.
/// * `version = N` — the schema version stamped onto every
///   `LogicalState` this workload produces. Defaults to `1`. Bump
///   this whenever the on-wire shape of the workload's state changes;
///   pair each bump with a `migrate_from(...)` entry for the previous
///   version so older envelopes still restore.
/// * `migrate_from(from_version, FromType, migration_fn)` — repeatable.
///   Declares that a `LogicalState` whose `version` field is
///   `from_version` should be decoded as `FromType`, then handed to
///   `migration_fn` (which must be a plain function
///   `fn(FromType) -> Self`). Each `migrate_from` entry adds one arm to
///   the generated `hydrate` match; envelope versions not covered
///   surface as `WorkloadDecodeError::UnsupportedVersion`.
///
/// # Example
///
/// ```ignore
/// use serde::{Deserialize, Serialize};
/// use wasm_continuity_macros::continuity_workload;
///
/// #[continuity_workload(encoding = postcard, effects = none)]
/// #[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
/// pub struct Form {
///     pub title: String,
///     pub body: String,
///     pub dirty: bool,
/// }
/// ```
///
/// After expansion, `Form` gains `snapshot_state`, `hydrate`, and an
/// impl of `Snapshotable` that agrees with them.
///
/// # Versioned example
///
/// ```ignore
/// #[derive(Serialize, Deserialize)]
/// pub struct FormV1 { pub title: String }
///
/// #[continuity_workload(
///     encoding = postcard,
///     effects = none,
///     version = 2,
///     migrate_from(1, FormV1, migrate_form_v1_to_v2),
/// )]
/// #[derive(Serialize, Deserialize)]
/// pub struct Form { pub title: String, pub subtitle: String }
///
/// fn migrate_form_v1_to_v2(v1: FormV1) -> Form {
///     Form { title: v1.title, subtitle: String::new() }
/// }
/// ```
#[proc_macro_attribute]
pub fn continuity_workload(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = match parse_workload_args(attr) {
        Ok(a) => a,
        Err(e) => return e.into_compile_error().into(),
    };
    let item_struct = parse_macro_input!(item as ItemStruct);
    expand_workload(&args, &item_struct).into()
}

#[allow(clippy::too_many_lines)]
fn expand_workload(args: &WorkloadArgs, item: &ItemStruct) -> TokenStream2 {
    let struct_ident = &item.ident;
    let identity_name = args
        .identity
        .clone()
        .unwrap_or_else(|| struct_ident.to_string());
    let identity_lit = LitStr::new(&identity_name, Span::call_site());
    let digest_seed = LitStr::new(&format!("{identity_name}-component"), Span::call_site());
    let encoding_variant = args.encoding.variant_ident();
    let encode_fn = args.encoding.encode_fn();
    let decode_fn = args.encoding.decode_fn();
    let version_lit = args.version;
    let (impl_generics, ty_generics, where_clause) = item.generics.split_for_impl();

    // `effects = none` is the only case the MVP emits — snapshot_for_freeze
    // returns an empty effect list. Keeping the branch explicit so the
    // future `declared` case has an obvious place to slot in.
    let snapshot_for_freeze_body = match args.effects {
        EffectsMode::None => quote! {
            (Self::snapshot_state(self), ::std::vec::Vec::new())
        },
    };

    // Build per-migration arms for the hydrate match. Each arm decodes
    // the older type from the raw bytes with the same encoding, then
    // calls the user-supplied transform to widen it into `Self`.
    let migration_arms = args.migrations.iter().map(|m| {
        let from_version = m.from_version;
        let from_type = &m.from_type;
        let handler = &m.handler;
        quote! {
            #from_version => {
                let old: #from_type = #decode_fn(&state.bytes).map_err(|e| {
                    ::wasm_continuity::WorkloadDecodeError::Decode(
                        ::std::format!("decode v{}: {}", #from_version, e),
                    )
                })?;
                ::core::result::Result::Ok(#handler(old))
            }
        }
    });

    let doc_inherent_snapshot = format!(
        "Encode this `{struct_ident}` into a portable [`LogicalState`] tagged with \
         `LogicalEncoding::{encoding_variant}` and schema version {version_lit}. \
         Generated by `#[continuity_workload]`."
    );
    let doc_inherent_hydrate = format!(
        "Decode a [`LogicalState`] back into a `{struct_ident}`. Refuses a mismatched \
         `LogicalEncoding` before deserializing so bytes written by a stranger scheme are \
         rejected up front. Version {version_lit} decodes directly; older versions listed \
         in `migrate_from(...)` are widened via the user-supplied transform before being \
         returned. Envelope versions outside the recognised set return \
         `WorkloadDecodeError::UnsupportedVersion`. Generated by `#[continuity_workload]`."
    );
    let doc_inherent_snapshot_for_freeze = "The [`LogicalState`] + [`EffectState`] pair a \
        freeze request needs. For a workload declared with `effects = none` the effect list \
        is always empty. Generated by `#[continuity_workload]`.";
    let doc_identity = format!(
        "Stable [`ComponentIdentity`] for the `{identity_name}` workload — same value on the \
         source and the destination so both sides seal / expect the same identity. \
         Generated by `#[continuity_workload]`."
    );

    quote! {
        #item

        impl #impl_generics #struct_ident #ty_generics #where_clause {
            #[doc = #doc_inherent_snapshot]
            #[must_use]
            pub fn snapshot_state(&self) -> ::wasm_continuity::LogicalState {
                let bytes = #encode_fn(self)
                    .expect(concat!(
                        "workload `",
                        stringify!(#struct_ident),
                        "` failed to encode — this is a bug in the workload's Serialize impl",
                    ));
                ::wasm_continuity::LogicalState::with_version(
                    ::wasm_continuity::LogicalEncoding::#encoding_variant,
                    #version_lit,
                    bytes,
                )
            }

            #[doc = #doc_inherent_hydrate]
            pub fn hydrate(
                state: &::wasm_continuity::LogicalState,
            ) -> ::core::result::Result<Self, ::wasm_continuity::WorkloadDecodeError> {
                let expected = ::wasm_continuity::LogicalEncoding::#encoding_variant;
                if state.encoding != expected {
                    return ::core::result::Result::Err(
                        ::wasm_continuity::WorkloadDecodeError::EncodingMismatch {
                            expected,
                            actual: state.encoding.clone(),
                        },
                    );
                }
                match state.version {
                    #version_lit => {
                        #decode_fn(&state.bytes).map_err(|e| {
                            ::wasm_continuity::WorkloadDecodeError::Decode(
                                ::std::format!("{}", e),
                            )
                        })
                    }
                    #(#migration_arms),*
                    other => ::core::result::Result::Err(
                        ::wasm_continuity::WorkloadDecodeError::UnsupportedVersion(other),
                    ),
                }
            }

            #[doc = #doc_inherent_snapshot_for_freeze]
            #[must_use]
            pub fn snapshot_for_freeze(
                &self,
            ) -> (
                ::wasm_continuity::LogicalState,
                ::std::vec::Vec<::wasm_continuity::EffectState>,
            ) {
                #snapshot_for_freeze_body
            }
        }

        impl #impl_generics ::wasm_continuity::Snapshotable for #struct_ident #ty_generics #where_clause {
            fn workload_identity() -> ::wasm_continuity::ComponentIdentity {
                ::wasm_continuity::ComponentIdentity {
                    name: ::std::string::String::from(#identity_lit),
                    version: ::std::string::String::from("0.1.0"),
                    digest: ::wasm_continuity::ComponentDigest::blake3_of(#digest_seed.as_bytes()),
                }
            }

            fn encoding() -> ::wasm_continuity::LogicalEncoding {
                ::wasm_continuity::LogicalEncoding::#encoding_variant
            }

            fn current_version() -> u32 {
                #version_lit
            }

            fn snapshot_state(&self) -> ::wasm_continuity::LogicalState {
                Self::snapshot_state(self)
            }

            fn snapshot_for_freeze(
                &self,
            ) -> (
                ::wasm_continuity::LogicalState,
                ::std::vec::Vec<::wasm_continuity::EffectState>,
            ) {
                Self::snapshot_for_freeze(self)
            }

            fn hydrate(
                state: &::wasm_continuity::LogicalState,
            ) -> ::core::result::Result<Self, ::wasm_continuity::WorkloadDecodeError> {
                Self::hydrate(state)
            }
        }

        #[doc = #doc_identity]
        #[must_use]
        pub fn component_identity() -> ::wasm_continuity::ComponentIdentity {
            <#struct_ident as ::wasm_continuity::Snapshotable>::workload_identity()
        }
    }
}

// ---------------------------------------------------------------------
// #[continuity_mutation]
// ---------------------------------------------------------------------

#[derive(Default)]
struct MutationArgs {
    no_dirty: bool,
}

impl Parse for MutationArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut out = Self::default();
        if input.is_empty() {
            return Ok(out);
        }
        let metas: Punctuated<Meta, Token![,]> = Punctuated::parse_terminated(input)?;
        for meta in metas {
            match meta {
                Meta::Path(path) if path.is_ident("no_dirty") => {
                    out.no_dirty = true;
                }
                other => {
                    return Err(Error::new(
                        other.span(),
                        "unknown `#[continuity_mutation]` option — the only recognised flag is `no_dirty`",
                    ));
                }
            }
        }
        Ok(out)
    }
}

/// Wrap a `&mut self` method so it participates in the fence protocol.
///
/// Rewrites the annotated method to:
///
/// 1. Accept a `&wasm_continuity_fencing::FenceGuard` as its second
///    parameter — call sites become `form.set_title(&fence, "x")`.
/// 2. Call `fence.verify_active()?` before running the original body,
///    so a fenced or quiescing workload refuses the mutation.
/// 3. Append `self.dirty = true;` immediately before the return —
///    unless the attribute opted out with
///    `#[continuity_mutation(no_dirty)]`. This is the compile-time
///    contract: opt in to the auto-flip by having a `dirty` field, or
///    opt out per-mutator.
/// 4. Lift the return type into
///    `Result<T, wasm_continuity_fencing::MutationError>` (with `T` the
///    original return type or `()` for a body-only fn), and wrap the
///    original expression / trailing block in `Ok(_)`.
///
/// # When to reach for `no_dirty`
///
/// The dirty auto-flip is a footgun for read-side accessors and for
/// mutations that explicitly clear the flag (e.g. `mark_saved`). Those
/// annotate `#[continuity_mutation(no_dirty)]` and take care of the
/// field themselves.
///
/// # Example
///
/// ```ignore
/// use wasm_continuity_macros::continuity_mutation;
///
/// impl Form {
///     #[continuity_mutation]
///     pub fn set_title(&mut self, title: impl Into<String>) {
///         self.title = title.into();
///     }
///
///     #[continuity_mutation(no_dirty)]
///     pub fn mark_saved(&mut self) {
///         self.dirty = false;
///     }
/// }
/// ```
///
/// After expansion, both call sites accept a `&FenceGuard` and return
/// `Result<(), MutationError>`.
#[proc_macro_attribute]
pub fn continuity_mutation(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as MutationArgs);
    let method = parse_macro_input!(item as ImplItemFn);
    match expand_mutation(&args, method) {
        Ok(ts) => ts.into(),
        Err(e) => e.into_compile_error().into(),
    }
}

fn expand_mutation(args: &MutationArgs, mut method: ImplItemFn) -> syn::Result<TokenStream2> {
    // Precondition: first argument is &mut self. Reject anything else
    // with a compile error that points at the whole signature so the
    // user is not left guessing where the fence should go.
    let sig_span = method.sig.span();
    let has_mut_self = matches!(method.sig.inputs.first(), Some(FnArg::Receiver(r)) if r.mutability.is_some() && r.reference.is_some());
    if !has_mut_self {
        return Err(Error::new(
            sig_span,
            "#[continuity_mutation] can only wrap methods whose first argument is `&mut self`",
        ));
    }

    // Inject `fence: &::wasm_continuity_fencing::FenceGuard` as the
    // second positional parameter. syn::punctuated exposes `insert`, but
    // we build a new Punctuated with the fence spliced in — simpler to
    // reason about and works cleanly on syn 2.
    let fence_arg: FnArg = syn::parse_quote! {
        fence: &::wasm_continuity_fencing::FenceGuard
    };
    let mut new_inputs: Punctuated<FnArg, Token![,]> = Punctuated::new();
    let mut receiver_taken = false;
    for arg in std::mem::take(&mut method.sig.inputs) {
        new_inputs.push(arg);
        if !receiver_taken {
            new_inputs.push(fence_arg.clone());
            receiver_taken = true;
        }
    }
    method.sig.inputs = new_inputs;

    // Rewrite the return type into Result<OrigT, MutationError>.
    let orig_ret: Type = match &method.sig.output {
        ReturnType::Default => syn::parse_quote!(()),
        ReturnType::Type(_, ty) => (**ty).clone(),
    };
    method.sig.output = syn::parse_quote! {
        -> ::core::result::Result<#orig_ret, ::wasm_continuity_fencing::MutationError>
    };

    // Wrap the body. We take the original block, prepend the fence check,
    // optionally append the dirty flip, and then wrap the tail expression
    // in `Ok(...)`.
    let orig_block = std::mem::replace(&mut method.block, syn::parse_quote!({}));
    let orig_span = orig_block.span();

    let dirty_stmt: TokenStream2 = if args.no_dirty {
        quote! {}
    } else {
        // Emit at the method's span so the compile error for a missing
        // `dirty` field points somewhere meaningful.
        quote_spanned! { orig_span =>
            self.dirty = true;
        }
    };

    // Execute the original body as a scoped expression so its own
    // `return` statements still trigger the return-type mismatch users
    // would expect — we do NOT try to rewrite early returns; users
    // opting into #[continuity_mutation] accept the wrapper's Result
    // shape end-to-end.
    let new_block: syn::Block = syn::parse_quote! {{
        <::wasm_continuity_fencing::FenceGuard>::verify_active(fence)
            .map_err(<::wasm_continuity_fencing::MutationError as ::core::convert::From<::wasm_continuity_fencing::FenceError>>::from)?;
        let __continuity_out: #orig_ret = #orig_block;
        #dirty_stmt
        ::core::result::Result::Ok(__continuity_out)
    }};
    method.block = new_block;

    Ok(quote! { #method })
}
