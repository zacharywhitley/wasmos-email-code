//! Public-API scan for wasmtime types (ADR-0029 §27).
//!
//! Complement to the [`crate::enforce`] dep-graph check:
//!
//! - **Dep-graph check** (Phase 5a): catches "a crate has a wasmtime
//!   dep". Enforced against the whole workspace.
//! - **Public-API scan** (this module, Phase 5b): catches "an
//!   allowlisted crate has a wasmtime type in a public signature".
//!   The dep-graph check permits the LTS adapter to have a wasmtime
//!   dep — the whole point is that ONE crate does the translation.
//!   But that crate's public API must NOT leak wasmtime types either;
//!   otherwise every downstream consumer inherits the version pin.
//!
//! ## What this scans
//!
//! Every `pub` item in the target crate's source (`.rs` files under
//! `src/`, excluding `tests/`, `examples/`, `benches/`, and `bin/`
//! since binaries + tests are internal, not part of the crate's
//! public API). For each `pub fn` / `pub struct` / `pub enum` /
//! `pub trait` / `pub type` / `pub const` / `pub static` / `pub use`,
//! walks the signature (params, return type, field types, trait
//! bounds, associated types, use path) and flags any `wasmtime` /
//! `wasmtime_wasi` / `wasmtime_wasi_http` reference.
//!
//! ## What this does NOT scan
//!
//! - Body implementations. `wasmtime::Engine::new(...)` inside a
//!   `pub fn` body is fine — only the signature leaks the type.
//! - `pub(crate)` items — those don't cross the crate boundary.
//! - Private items — same.
//! - Macro-generated code. If a `wasmtime::component::bindgen!`
//!   macro expansion emits public types, the scan sees the invocation
//!   but not the expanded output. Adapter policy: keep bindgen output
//!   `pub(crate)`, re-export only wasmos-owned wrapper types.

use std::fs;
use std::path::{Path, PathBuf};

use syn::visit::{self, Visit};
use syn::{Item, TypePath, UseTree, Visibility};

/// One public-API violation.
#[derive(Debug, Clone)]
pub struct ApiViolation {
    /// The `.rs` file the violation was found in (repo-relative).
    pub file: PathBuf,
    /// The name of the `pub` item that leaks the type, if the visitor
    /// can attribute one.
    pub item: String,
    /// The wasmtime path found (e.g. `wasmtime::Engine`,
    /// `wasmtime_wasi::WasiCtx`).
    pub path: String,
}

impl std::fmt::Display for ApiViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}  in `{}`  ({})", self.item, self.path, self.file.display())
    }
}

/// Scan every `.rs` file under `crate_src` (typically `<crate>/src/`)
/// for public items whose signatures reference wasmtime crates.
///
/// Recursive: walks subdirectories. Skips `tests/`, `examples/`,
/// `benches/`, and `bin/` at any level.
pub fn scan_pub_wasmtime_types(crate_src: &Path) -> std::io::Result<Vec<ApiViolation>> {
    let mut violations = Vec::new();
    walk_rs_files(crate_src, &mut |file_path| {
        let src = fs::read_to_string(file_path)?;
        let file = match syn::parse_file(&src) {
            Ok(f) => f,
            Err(_) => {
                // A parse failure is not a policy violation; just
                // skip and let the compiler surface the error.
                return Ok(());
            }
        };
        let mut visitor = PubWasmtimeVisitor {
            file: file_path.to_path_buf(),
            enclosing_item: None,
            found: &mut violations,
        };
        visitor.visit_file(&file);
        Ok(())
    })?;
    Ok(violations)
}

/// Recursively yield every `.rs` file under `root`, skipping the
/// "internal" directories (`tests`, `examples`, `benches`, `bin`).
fn walk_rs_files(
    root: &Path,
    callback: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if !root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, "tests" | "examples" | "benches" | "bin" | "target") {
                continue;
            }
            walk_rs_files(&path, callback)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            callback(&path)?;
        }
    }
    Ok(())
}

/// AST visitor: records the innermost enclosing `pub` item name so
/// each type-path leak is attributed cleanly, and walks type paths
/// looking for wasmtime references.
struct PubWasmtimeVisitor<'v> {
    file: PathBuf,
    enclosing_item: Option<String>,
    found: &'v mut Vec<ApiViolation>,
}

impl<'v> PubWasmtimeVisitor<'v> {
    fn set_enclosing<F: FnOnce(&mut Self)>(&mut self, item: String, body: F) {
        let prev = self.enclosing_item.replace(item);
        body(self);
        self.enclosing_item = prev;
    }

    fn record(&mut self, path: String) {
        let item = self.enclosing_item.clone().unwrap_or_else(|| "<unknown>".to_string());
        self.found.push(ApiViolation { file: self.file.clone(), item, path });
    }
}

impl<'ast> Visit<'ast> for PubWasmtimeVisitor<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        // Only descend into items that are actually part of the
        // public API surface. For modules that means "pub" or
        // (implicitly public inside a pub tree) — we conservatively
        // descend into every `pub mod` and let the per-item pub check
        // gate the inner items.
        match item {
            Item::Fn(f) if is_public(&f.vis) => {
                self.set_enclosing(format!("pub fn {}", f.sig.ident), |v| {
                    // Walk the signature — parameters + return type.
                    for input in &f.sig.inputs {
                        v.visit_fn_arg(input);
                    }
                    v.visit_return_type(&f.sig.output);
                    for gp in &f.sig.generics.params {
                        v.visit_generic_param(gp);
                    }
                    if let Some(w) = &f.sig.generics.where_clause {
                        v.visit_where_clause(w);
                    }
                });
            }
            Item::Struct(s) if is_public(&s.vis) => {
                self.set_enclosing(format!("pub struct {}", s.ident), |v| {
                    for field in &s.fields {
                        if is_public(&field.vis) {
                            v.visit_type(&field.ty);
                        }
                    }
                    for gp in &s.generics.params {
                        v.visit_generic_param(gp);
                    }
                });
            }
            Item::Enum(e) if is_public(&e.vis) => {
                self.set_enclosing(format!("pub enum {}", e.ident), |v| {
                    for variant in &e.variants {
                        for field in &variant.fields {
                            v.visit_type(&field.ty);
                        }
                    }
                });
            }
            Item::Trait(t) if is_public(&t.vis) => {
                self.set_enclosing(format!("pub trait {}", t.ident), |v| {
                    for item in &t.items {
                        v.visit_trait_item(item);
                    }
                });
            }
            Item::Type(ty) if is_public(&ty.vis) => {
                self.set_enclosing(format!("pub type {}", ty.ident), |v| {
                    v.visit_type(&ty.ty);
                });
            }
            Item::Const(c) if is_public(&c.vis) => {
                self.set_enclosing(format!("pub const {}", c.ident), |v| {
                    v.visit_type(&c.ty);
                });
            }
            Item::Static(s) if is_public(&s.vis) => {
                self.set_enclosing(format!("pub static {}", s.ident), |v| {
                    v.visit_type(&s.ty);
                });
            }
            Item::Use(u) if is_public(&u.vis) => {
                // `pub use wasmtime::Foo;` re-exports the wasmtime
                // type as this crate's public API. Catch by
                // stringifying the use tree and checking for a
                // wasmtime-family prefix.
                let s = use_tree_to_string(&u.tree);
                if let Some(hit) = wasmtime_prefix(&s) {
                    self.set_enclosing(format!("pub use {s}"), |v| v.record(hit.to_string()));
                }
            }
            Item::Mod(m) => {
                // Descend into any module — we care about pub items
                // inside pub modules; a private module can't expose
                // pub types externally so the descent is harmless.
                if let Some((_, items)) = &m.content {
                    for i in items {
                        self.visit_item(i);
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_type_path(&mut self, node: &'ast TypePath) {
        // The primary check. Any Type path whose leading segment is
        // wasmtime / wasmtime_wasi / wasmtime_wasi_http is a leak.
        if let Some(first) = node.path.segments.first() {
            let name = first.ident.to_string();
            if matches!(name.as_str(), "wasmtime" | "wasmtime_wasi" | "wasmtime_wasi_http") {
                let rendered = quote_path(node);
                self.record(rendered);
            }
        }
        visit::visit_type_path(self, node);
    }
}

fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

/// Render a `syn::TypePath` back to a `foo::bar::Baz` string. Small
/// hand-rolled formatter — depending on `quote` for this would pull
/// a whole macro-quote crate for no gain.
fn quote_path(tp: &TypePath) -> String {
    let mut out = String::new();
    if tp.qself.is_some() {
        out.push('<');
        out.push_str("qself");
        out.push('>');
    }
    for (i, seg) in tp.path.segments.iter().enumerate() {
        if i > 0 {
            out.push_str("::");
        }
        out.push_str(&seg.ident.to_string());
    }
    out
}

/// Render a `syn::UseTree` to a `foo::bar::Baz` string. Only the
/// prefix matters for the wasmtime check.
fn use_tree_to_string(tree: &UseTree) -> String {
    match tree {
        UseTree::Path(p) => format!("{}::{}", p.ident, use_tree_to_string(&p.tree)),
        UseTree::Name(n) => n.ident.to_string(),
        UseTree::Rename(r) => format!("{} as {}", r.ident, r.rename),
        UseTree::Glob(_) => "*".to_string(),
        UseTree::Group(g) => {
            let inner: Vec<_> = g.items.iter().map(use_tree_to_string).collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// Return the matching wasmtime prefix if `s` starts with one.
fn wasmtime_prefix(s: &str) -> Option<&'static str> {
    for prefix in ["wasmtime_wasi_http", "wasmtime_wasi", "wasmtime"] {
        if s.starts_with(prefix) {
            return Some(prefix);
        }
    }
    None
}
