//! `fc-model generate-sdk` — emit a Rust module from a compiled
//! model.
//!
//! The generated code is a plain `pub mod` tree with:
//!
//! - a `MODEL_ID` constant (hex; usable with
//!   [`security_model_iam::Verification::require_security_model`]-
//!   style call sites),
//! - `capabilities::` — `const OPERATION` names in kebab-to-
//!   SCREAMING_SNAKE, values are the WIT-canonical operation
//!   strings.
//! - `principals::` — `const NAMES` for each principal category.
//! - `relationships::` — `const NAMES` for each relationship.
//! - `resources::` — `const NAMES` for each resource.
//!
//! Compile the generated file into any Rust crate. The intent is
//! a caller writing:
//!
//! ```rust,ignore
//! use my_model::capabilities;
//! let op = Operation {
//!     interface: capabilities::TEGMENTUM_GIT_REPOSITORY.into(),
//!     method: "read".into(),
//!     ...
//! };
//! ```
//!
//! never has to spell out the WIT-canonical string.
//!
//! # Non-goals
//!
//! - No TS emitter yet. Adding one is a matter of writing a second
//!   `render_ts` function against the same [`CompiledModel`]
//!   traversal; the shape below stays the source of truth.

use std::fmt::Write as _;
use std::io::Write;

use security_model_core::CompiledModel;

use crate::ExitCode;

/// Command-line inputs for `fc-model generate-sdk`.
#[derive(Clone, Debug)]
pub struct GenerateSdkArgs {
    /// Compiled-model JSON or raw source (TOML/JSON).
    pub model: std::path::PathBuf,
    /// Output language. `rust` is the only value supported today.
    pub language: Language,
    /// Module name for the generated file. Defaults to a slug of
    /// the model's namespace.
    pub module: Option<String>,
}

/// Which language the generator emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    /// Rust `mod` tree with `pub const` string literals.
    Rust,
    /// TypeScript ES module — `export const` scalars plus grouped
    /// `as const` object literals for principals / relationships /
    /// resources / capabilities. `as const` gives consumers narrow
    /// string-literal types, so a caller writing
    /// `capabilities.TEGMENTUM_GIT_REPOSITORY_READ` gets a type
    /// like `"tegmentum:git/repository.read@1.0.0"` — not `string`
    /// — which is what a downstream TS type-checker expects.
    TypeScript,
}

impl std::str::FromStr for Language {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Ok(Language::Rust),
            "typescript" | "ts" => Ok(Language::TypeScript),
            other => Err(format!(
                "unknown language `{other}` (expected `rust` or `typescript`)"
            )),
        }
    }
}

/// Run `fc-model generate-sdk`.
pub fn run(args: &GenerateSdkArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let model = match crate::inspect::load_or_compile_model(&args.model, stderr) {
        Ok(m) => m,
        Err(code) => return code,
    };
    let module = args
        .module
        .clone()
        .unwrap_or_else(|| default_module_name(&model));
    let out = match args.language {
        Language::Rust => render_rust(&model, &module),
        Language::TypeScript => render_typescript(&model),
    };
    if let Err(e) = stdout.write_all(out.as_bytes()) {
        let _ = writeln!(stderr, "fc-model generate-sdk: writing output: {e}");
        return ExitCode::Framing;
    }
    ExitCode::Allow
}

// ─── Rust emitter ──────────────────────────────────────────────

/// Emit a Rust module for `model` under `module_name`. Result is
/// syntactically valid Rust that a caller can drop into their
/// crate.
pub fn render_rust(model: &CompiledModel, module_name: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "//! Auto-generated from security model `{}@{}`.\n\
         //!\n\
         //! Do not hand-edit — regenerate with `fc-model generate-sdk`.\n\
         //! Model id: `{}`.",
        model.source.namespace, model.source.version, model.id,
    );
    let _ = writeln!(out, "\n#![allow(dead_code)]");
    let _ = writeln!(out, "\npub mod {module_name} {{");
    let _ = writeln!(
        out,
        "    /// SHA-256 model id, hex. Pass to `Verification::require_security_model`\n    /// on the caller side to bind a decision to this specific model version."
    );
    let _ = writeln!(
        out,
        "    pub const MODEL_ID: &str = \"{}\";",
        model.id
    );
    let _ = writeln!(
        out,
        "    /// Model namespace as declared in the source (e.g. `ai.tegmentum.git`)."
    );
    let _ = writeln!(
        out,
        "    pub const NAMESPACE: &str = \"{}\";",
        escape_rust_str(&model.source.namespace)
    );
    let _ = writeln!(
        out,
        "    /// Model version as declared in the source."
    );
    let _ = writeln!(
        out,
        "    pub const VERSION: &str = \"{}\";",
        escape_rust_str(&model.source.version)
    );

    render_section(&mut out, "principals", &collect_principals(model));
    render_section(&mut out, "relationships", &collect_relationships(model));
    render_section(&mut out, "resources", &collect_resources(model));
    render_section(&mut out, "capabilities", &collect_capabilities(model));

    let _ = writeln!(out, "}}");
    out
}

fn render_section(out: &mut String, name: &str, entries: &[(String, String, Option<String>)]) {
    let _ = writeln!(out, "\n    /// {name} vocabulary from the model.");
    let _ = writeln!(out, "    pub mod {name} {{");
    for (ident, value, note) in entries {
        if let Some(note) = note {
            let _ = writeln!(out, "        /// {}", escape_rust_doc(note));
        }
        let _ = writeln!(
            out,
            "        pub const {ident}: &str = \"{value}\";",
            value = escape_rust_str(value)
        );
    }
    let _ = writeln!(out, "    }}");
}

fn collect_principals(model: &CompiledModel) -> Vec<(String, String, Option<String>)> {
    model
        .source
        .principals
        .iter()
        .map(|p| (to_screaming_snake(&p.name), p.name.clone(), None))
        .collect()
}

fn collect_relationships(model: &CompiledModel) -> Vec<(String, String, Option<String>)> {
    model
        .source
        .relationships
        .iter()
        .map(|r| {
            (
                to_screaming_snake(&r.name),
                r.name.clone(),
                Some(format!("{} : {} -> {}", r.name, r.from, r.to)),
            )
        })
        .collect()
}

fn collect_resources(model: &CompiledModel) -> Vec<(String, String, Option<String>)> {
    model
        .source
        .resources
        .iter()
        .map(|r| {
            (
                to_screaming_snake(&r.name),
                r.name.clone(),
                Some(format!("WIT type: {}", r.wit_type)),
            )
        })
        .collect()
}

fn collect_capabilities(model: &CompiledModel) -> Vec<(String, String, Option<String>)> {
    model
        .source
        .capabilities
        .iter()
        .map(|c| {
            (
                capability_ident(&c.operation),
                c.operation.clone(),
                c.resource_parameter
                    .as_deref()
                    .map(|rp| format!("Resource-scoped on `{rp}`.")),
            )
        })
        .collect()
}

/// Turn a WIT operation string into a Rust ident. The input has
/// the shape `namespace:package/interface.method@version`;
/// map every non-alnum character to `_` and uppercase.
fn capability_ident(op: &str) -> String {
    // Drop `@version` for the identifier — versions collide across
    // capabilities that differ ONLY in version, so callers should
    // rev the whole SDK. We still stamp the version into the
    // string value so a caller cannot accidentally invoke against
    // a mismatched model.
    let base = match op.rsplit_once('@') {
        Some((prefix, _version)) => prefix,
        None => op,
    };
    to_screaming_snake(base)
}

fn to_screaming_snake(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_underscore = true; // avoid leading _
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            for uc in ch.to_uppercase() {
                out.push(uc);
            }
            prev_underscore = false;
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    // Guarantee a Rust ident — leading digit is illegal.
    if out.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
        out.insert(0, '_');
    }
    if out.is_empty() {
        out.push_str("UNNAMED");
    }
    out
}

fn default_module_name(model: &CompiledModel) -> String {
    let mut s = String::new();
    let mut prev_underscore = true;
    for ch in model.source.namespace.chars() {
        if ch.is_ascii_alphanumeric() {
            for lc in ch.to_lowercase() {
                s.push(lc);
            }
            prev_underscore = false;
        } else if !prev_underscore {
            s.push('_');
            prev_underscore = true;
        }
    }
    while s.ends_with('_') {
        s.pop();
    }
    if s.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
        s.insert(0, '_');
    }
    if s.is_empty() {
        s = "security_model".into();
    }
    s
}

fn escape_rust_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn escape_rust_doc(s: &str) -> String {
    s.replace('\n', " ")
}

// ─── TypeScript emitter ────────────────────────────────────────

/// Emit a TypeScript ES module for `model`.
///
/// Shape:
///
/// ```ts
/// export const MODEL_ID = "…" as const;
/// export const NAMESPACE = "…" as const;
/// export const VERSION = "…" as const;
///
/// export const principals = { USER: "user", … } as const;
/// export const relationships = { MEMBER_OF: "member-of", … } as const;
/// export const resources = { REPO: "repo", … } as const;
/// export const capabilities = {
///   TEGMENTUM_GIT_REPOSITORY_READ: "tegmentum:git/repository.read@1.0.0",
///   …
/// } as const;
///
/// export type Capability = typeof capabilities[keyof typeof capabilities];
/// export type Principal = typeof principals[keyof typeof principals];
/// export type Relationship = typeof relationships[keyof typeof relationships];
/// export type Resource = typeof resources[keyof typeof resources];
/// ```
///
/// The `as const` idiom gives narrow string-literal types on
/// every constant — consumers get the same tightness a hand-
/// authored SDK would provide. The four exported `type`
/// aliases let a caller write function signatures like
/// `fn allow(op: Capability)` with the exact discriminated
/// union baked in.
pub fn render_typescript(model: &CompiledModel) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Auto-generated from security model `{}@{}`.\n\
         //\n\
         // Do not hand-edit — regenerate with `fc-model generate-sdk --language typescript`.\n\
         // Model id: `{}`.",
        model.source.namespace, model.source.version, model.id,
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "/** SHA-256 model id (hex). Bind a decision to this specific model version. */"
    );
    let _ = writeln!(
        out,
        "export const MODEL_ID = \"{}\" as const;",
        model.id
    );
    let _ = writeln!(
        out,
        "/** Model namespace as declared in the source (e.g. `ai.tegmentum.git`). */"
    );
    let _ = writeln!(
        out,
        "export const NAMESPACE = \"{}\" as const;",
        escape_ts_str(&model.source.namespace)
    );
    let _ = writeln!(out, "/** Model version as declared in the source. */");
    let _ = writeln!(
        out,
        "export const VERSION = \"{}\" as const;",
        escape_ts_str(&model.source.version)
    );

    render_ts_object(&mut out, "principals", &collect_principals(model));
    render_ts_object(&mut out, "relationships", &collect_relationships(model));
    render_ts_object(&mut out, "resources", &collect_resources(model));
    render_ts_object(&mut out, "capabilities", &collect_capabilities(model));

    // Exported union types — one per vocabulary category. The
    // `keyof typeof` pattern produces the discriminated union of
    // string literals a consumer can then use in function
    // signatures (e.g. `function allow(cap: Capability)`).
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "/** Union of all capability operation strings declared by the model. */"
    );
    let _ = writeln!(
        out,
        "export type Capability = typeof capabilities[keyof typeof capabilities];"
    );
    let _ = writeln!(
        out,
        "/** Union of all principal category names. */"
    );
    let _ = writeln!(
        out,
        "export type Principal = typeof principals[keyof typeof principals];"
    );
    let _ = writeln!(
        out,
        "/** Union of all relationship names. */"
    );
    let _ = writeln!(
        out,
        "export type Relationship = typeof relationships[keyof typeof relationships];"
    );
    let _ = writeln!(
        out,
        "/** Union of all resource names. */"
    );
    let _ = writeln!(
        out,
        "export type Resource = typeof resources[keyof typeof resources];"
    );
    out
}

fn render_ts_object(
    out: &mut String,
    name: &str,
    entries: &[(String, String, Option<String>)],
) {
    let _ = writeln!(out);
    let _ = writeln!(out, "/** {name} vocabulary from the model. */");
    let _ = writeln!(out, "export const {name} = {{");
    for (ident, value, note) in entries {
        if let Some(note) = note {
            let _ = writeln!(out, "  /** {} */", escape_ts_doc(note));
        }
        let _ = writeln!(
            out,
            "  {ident}: \"{value}\",",
            value = escape_ts_str(value)
        );
    }
    let _ = writeln!(out, "}} as const;");
}

fn escape_ts_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn escape_ts_doc(s: &str) -> String {
    // JSDoc block comments — collapse newlines and escape the
    // `*/` sequence so an interior slash-star doesn't close the
    // comment early.
    s.replace('\n', " ").replace("*/", "*\\/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, ModelSource, PrincipalType,
        RelationshipDef, ResourceDef, SecurityModel,
    };

    fn build_model() -> CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "ai.tegmentum.git".into(),
                version: "1.0.0".into(),
                principals: vec![
                    PrincipalType { name: "user".into() },
                    PrincipalType {
                        name: "service".into(),
                    },
                ],
                attributes: vec![AttributeDef {
                    principal: "user".into(),
                    name: "verified".into(),
                    ty: AttributeType::Bool,
                }],
                relationships: vec![RelationshipDef {
                    name: "member-of".into(),
                    from: "user".into(),
                    to: "user".into(),
                }],
                resources: vec![ResourceDef {
                    name: "repo".into(),
                    wit_type: "tegmentum:git/types.repo".into(),
                }],
                capabilities: vec![
                    CapabilityDef {
                        operation: "tegmentum:git/repository.read@1.0.0".into(),
                        resource_parameter: Some("repo".into()),
                    },
                    CapabilityDef {
                        operation: "tegmentum:git/repository.write@1.0.0".into(),
                        resource_parameter: Some("repo".into()),
                    },
                ],
            },
        })
        .unwrap()
    }

    // ── ident conversion ────────────────────────────────────────

    #[test]
    fn to_screaming_snake_replaces_non_alnum() {
        assert_eq!(to_screaming_snake("user"), "USER");
        assert_eq!(to_screaming_snake("member-of"), "MEMBER_OF");
        assert_eq!(to_screaming_snake("tegmentum:git/types.repo"), "TEGMENTUM_GIT_TYPES_REPO");
    }

    #[test]
    fn to_screaming_snake_drops_leading_and_trailing_separators() {
        assert_eq!(to_screaming_snake("...foo!"), "FOO");
        assert_eq!(to_screaming_snake("__leading"), "LEADING");
    }

    #[test]
    fn to_screaming_snake_handles_leading_digit() {
        // A generated ident starting with a digit is illegal in
        // Rust — the emitter must add an underscore prefix.
        assert_eq!(to_screaming_snake("2fa"), "_2FA");
    }

    #[test]
    fn capability_ident_drops_version_suffix() {
        // Two capabilities that differ only in version would
        // otherwise produce colliding idents. The version stays in
        // the string value.
        assert_eq!(
            capability_ident("tegmentum:git/repository.read@1.0.0"),
            "TEGMENTUM_GIT_REPOSITORY_READ"
        );
        assert_eq!(
            capability_ident("tegmentum:git/repository.read@2.0.0"),
            "TEGMENTUM_GIT_REPOSITORY_READ"
        );
    }

    #[test]
    fn capability_ident_no_at_leaves_string_unchanged_beyond_snakecase() {
        assert_eq!(
            capability_ident("wasi:fs/read"),
            "WASI_FS_READ"
        );
    }

    // ── module name defaults ────────────────────────────────────

    #[test]
    fn default_module_name_slugs_namespace() {
        let m = build_model();
        assert_eq!(default_module_name(&m), "ai_tegmentum_git");
    }

    // ── render_rust: shape ─────────────────────────────────────

    #[test]
    fn render_rust_produces_a_module_with_every_section() {
        let m = build_model();
        let out = render_rust(&m, "my_model");
        assert!(out.contains("pub mod my_model {"));
        assert!(out.contains(&format!("pub const MODEL_ID: &str = \"{}\";", m.id)));
        assert!(out.contains("pub const NAMESPACE: &str = \"ai.tegmentum.git\";"));
        // Sections present.
        assert!(out.contains("pub mod principals"));
        assert!(out.contains("pub mod relationships"));
        assert!(out.contains("pub mod resources"));
        assert!(out.contains("pub mod capabilities"));
        // Sample constants.
        assert!(out.contains("pub const USER: &str = \"user\";"));
        assert!(out.contains("pub const MEMBER_OF: &str = \"member-of\";"));
        assert!(out.contains(
            "pub const TEGMENTUM_GIT_REPOSITORY_READ: &str = \"tegmentum:git/repository.read@1.0.0\";"
        ));
        assert!(out.contains(
            "pub const TEGMENTUM_GIT_REPOSITORY_WRITE: &str = \"tegmentum:git/repository.write@1.0.0\";"
        ));
    }

    #[test]
    fn render_rust_stamps_resource_scope_annotation_on_capability_docs() {
        let m = build_model();
        let out = render_rust(&m, "m");
        // The docstring for a resource-scoped capability names the
        // resource parameter so operators reading the SDK see the
        // binding.
        assert!(out.contains("Resource-scoped on `repo`."));
    }

    #[test]
    fn render_rust_output_is_parseable_when_run_through_syn() {
        // Sanity: the output must be syntactically valid Rust. We
        // don't want syn as a runtime dep, so use `rustc --emit=metadata`
        // in a separate integration test if desired. Here we just
        // check nothing garbles the string balance.
        let m = build_model();
        let out = render_rust(&m, "m");
        let opens = out.matches('{').count();
        let closes = out.matches('}').count();
        assert_eq!(opens, closes, "brace count mismatch");
        // Every `pub const NAME: &str = "..."` line ends with `;`.
        for line in out.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("pub const") {
                assert!(trimmed.ends_with(';'), "unterminated const: {trimmed}");
            }
        }
    }

    // ── Language::from_str ─────────────────────────────────────

    #[test]
    fn language_parses_aliases() {
        use std::str::FromStr;
        assert_eq!(Language::from_str("rust").unwrap(), Language::Rust);
        assert_eq!(Language::from_str("RS").unwrap(), Language::Rust);
        assert_eq!(Language::from_str("typescript").unwrap(), Language::TypeScript);
        assert_eq!(Language::from_str("TS").unwrap(), Language::TypeScript);
        assert!(Language::from_str("python").is_err());
    }

    // ── TS emitter ─────────────────────────────────────────────

    #[test]
    fn render_typescript_produces_es_module_with_every_section() {
        let m = build_model();
        let out = render_typescript(&m);
        assert!(out.contains(&format!("export const MODEL_ID = \"{}\" as const;", m.id)));
        assert!(out.contains("export const NAMESPACE = \"ai.tegmentum.git\" as const;"));
        assert!(out.contains("export const principals = {"));
        assert!(out.contains("export const relationships = {"));
        assert!(out.contains("export const resources = {"));
        assert!(out.contains("export const capabilities = {"));
        assert!(out.contains("} as const;"));
        // Sample constants.
        assert!(out.contains("USER: \"user\","));
        assert!(out.contains("MEMBER_OF: \"member-of\","));
        assert!(out.contains(
            "TEGMENTUM_GIT_REPOSITORY_READ: \"tegmentum:git/repository.read@1.0.0\","
        ));
        assert!(out.contains(
            "TEGMENTUM_GIT_REPOSITORY_WRITE: \"tegmentum:git/repository.write@1.0.0\","
        ));
    }

    #[test]
    fn render_typescript_emits_union_type_aliases() {
        // The four `export type X = typeof x[keyof typeof x]`
        // lines give consumers a discriminated string-literal
        // union per vocabulary category — the whole reason to
        // emit TS instead of just a JSON file.
        let m = build_model();
        let out = render_typescript(&m);
        assert!(out.contains(
            "export type Capability = typeof capabilities[keyof typeof capabilities];"
        ));
        assert!(out.contains(
            "export type Principal = typeof principals[keyof typeof principals];"
        ));
        assert!(out.contains(
            "export type Relationship = typeof relationships[keyof typeof relationships];"
        ));
        assert!(
            out.contains("export type Resource = typeof resources[keyof typeof resources];")
        );
    }

    #[test]
    fn render_typescript_carries_resource_scope_annotation_in_jsdoc() {
        let m = build_model();
        let out = render_typescript(&m);
        // Docs use JSDoc `/** ... */`; the resource-scope note
        // survives the escape pass.
        assert!(out.contains("Resource-scoped on `repo`."));
    }

    #[test]
    fn render_typescript_escapes_star_slash_in_docs() {
        // A doc string that contained `*/` would prematurely
        // close the JSDoc block — the escape pass replaces it
        // with `*\/`.
        let mut m = build_model();
        // Force a resource whose WIT type contains `*/`.
        m.source.resources.push(security_model_core::ResourceDef {
            name: "sneaky".into(),
            wit_type: "close */ me".into(),
        });
        let out = render_typescript(&m);
        assert!(!out.contains("close */ me"), "unescaped */ would close the JSDoc block");
        assert!(out.contains("close *\\/ me"));
    }

    #[test]
    fn render_typescript_braces_balance() {
        let m = build_model();
        let out = render_typescript(&m);
        assert_eq!(out.matches('{').count(), out.matches('}').count());
    }
}
