//! DSL → WGSL macro-substitution engine.
//!
//! Given the DSL source of a LiteRT GPU op kernel (the C++
//! string built up in `common/tasks/<op>.cc`) and a
//! [`Precision`], produce a WGSL shader string ready for
//! `wgpuDeviceCreateShaderModule`.
//!
//! # Substitution model
//!
//! LiteRT's DSL uses `#define`-style macro names that appear
//! as bare identifiers in the source.  Some are simple
//! identifiers (`GLOBAL_ID_0`); others are function-like
//! macros with arguments (`INIT_FLT4v4(v0, v1, v2, v3)`,
//! `SUB_GROUP_BROADCAST(V, ID)`).  This engine handles both,
//! matching whole tokens so `FLT4` doesn't match `FLT4x4`
//! (see the token-boundary test).
//!
//! # Not in scope
//!
//! - The `args.<tensor>.Read(...)` argument-descriptor system.
//!   That's E.2; see `docs/litert-cl-kernel-inventory.md` for
//!   the split.  This engine leaves those tokens untouched so
//!   E.2 can walk them separately.
//! - The `$0` placeholder that appears in `MAIN_FUNCTION($0) {`
//!   — LiteRT substitutes the argument-list expansion there
//!   at load time.  E.2 handles it.

use crate::defines::{
    wgsl_common_defines_with, wgsl_shader_header_with, Precision, SubgroupStrategy, WgslDefine,
};

/// Errors the substitution engine may raise.  Kept narrow so
/// callers can `match` on the class.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LowerError {
    /// A function-like macro invocation in the source has a
    /// mismatched arity vs. the define table's declaration.
    /// `name` is the macro; `expected` / `got` are the arity
    /// counts.
    MacroArityMismatch {
        name: String,
        expected: usize,
        got: usize,
    },
}

impl std::fmt::Display for LowerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MacroArityMismatch { name, expected, got } => write!(
                f,
                "macro {name} arity mismatch: expected {expected} args, got {got}"
            ),
        }
    }
}

impl std::error::Error for LowerError {}

/// Lower a DSL source string to a full WGSL shader.  Prepends
/// [`wgsl_shader_header`] then applies every macro from
/// [`wgsl_common_defines`] to the source.
///
/// Uses the default [`SubgroupStrategy::SharedMemFallback`];
/// callers who know their target supports native WGSL
/// subgroups use [`lower_to_wgsl_with`] with
/// [`SubgroupStrategy::NativeSubgroups`].
pub fn lower_to_wgsl(dsl_source: &str, precision: Precision) -> Result<String, LowerError> {
    lower_to_wgsl_with(dsl_source, precision, SubgroupStrategy::default())
}

/// Variant of [`lower_to_wgsl`] that picks a
/// [`SubgroupStrategy`] explicitly.
pub fn lower_to_wgsl_with(
    dsl_source: &str,
    precision: Precision,
    strategy: SubgroupStrategy,
) -> Result<String, LowerError> {
    let defines = wgsl_common_defines_with(precision, strategy);
    let body = substitute(dsl_source, &defines)?;
    let mut out = wgsl_shader_header_with(precision, strategy);
    out.push_str(&body);
    Ok(out)
}

/// Apply a list of `WgslDefine`s to the source.  Function-like
/// macros are processed first (longest name-prefix first so
/// `INIT_FLT4v4(...)` is matched before `INIT_FLT4(...)`);
/// simple identifier macros run next.
///
/// Pass ordering matters because a function-like macro's
/// replacement may itself contain a simple-identifier macro
/// (e.g. `INIT_FLT4v4` expands to `vec4<f32>(v0,v1,v2,v3)`
/// — no further substitution needed today, but keeping the
/// two passes prevents future replacements from breaking).
pub fn substitute(
    source: &str,
    defines: &[WgslDefine],
) -> Result<String, LowerError> {
    // Split defines into function-like (contain `(`) and
    // simple.  Sort function-like by name-length descending
    // so `INIT_FLT4v4(...)` beats `INIT_FLT4(...)` prefix-wise.
    let mut fnlike: Vec<&WgslDefine> =
        defines.iter().filter(|d| d.name.contains('(')).collect();
    let simple: Vec<&WgslDefine> =
        defines.iter().filter(|d| !d.name.contains('(')).collect();
    fnlike.sort_by(|a, b| b.name.len().cmp(&a.name.len()));

    // Pass 1 — function-like macros.  Each define's `name`
    // encodes the arity: count commas in the arg-list.
    let mut current = source.to_owned();
    for def in &fnlike {
        let (macro_name, arg_names) = parse_fnlike(&def.name);
        current = replace_fnlike(&current, macro_name, &arg_names, &def.replacement)?;
    }

    // Pass 2 — simple identifier macros.  Whole-token match
    // so `FLT4` doesn't match `FLT4x4` or `MY_FLT4_HELPER`.
    for def in &simple {
        current = replace_token(&current, def.name, &def.replacement);
    }

    Ok(current)
}

/// Split a function-like macro declaration into its name +
/// argument names.  `"INIT_FLT4v4(v0, v1, v2, v3)"` →
/// (`"INIT_FLT4v4"`, `["v0", "v1", "v2", "v3"]`).
fn parse_fnlike(decl: &str) -> (&str, Vec<&str>) {
    let paren = decl.find('(').expect("caller filtered fn-like");
    let name = &decl[..paren];
    let args_str = decl[paren + 1..decl.len() - 1].trim();
    if args_str.is_empty() {
        return (name, Vec::new());
    }
    let args: Vec<&str> = args_str.split(',').map(|s| s.trim()).collect();
    (name, args)
}

/// Walk `source` and replace every invocation of the
/// function-like macro `name(a, b, ...)` with its
/// `replacement` template with each `arg_names[i]` substituted
/// for the caller-supplied expression.
///
/// Uses a lightweight state machine — no regex.  Handles
/// balanced parentheses inside arguments (so
/// `INIT_FLT4v4(a, b, f(x, y), d)` parses as 4 args, with
/// `f(x, y)` treated as one arg).
fn replace_fnlike(
    source: &str,
    name: &str,
    arg_names: &[&str],
    replacement: &str,
) -> Result<String, LowerError> {
    let mut out = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let name_bytes = name.as_bytes();
    while i < bytes.len() {
        // Match `name` at a token boundary followed by `(`.
        let boundary_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
        let name_matches = boundary_ok
            && i + name_bytes.len() <= bytes.len()
            && &bytes[i..i + name_bytes.len()] == name_bytes;
        let paren_after = name_matches
            && i + name_bytes.len() < bytes.len()
            && bytes[i + name_bytes.len()] == b'(';
        if paren_after {
            // Find the matching close paren, splitting by top-level commas.
            let arg_start = i + name_bytes.len() + 1;
            let (args, end_after_close) = match parse_arg_list(source, arg_start) {
                Some(v) => v,
                None => {
                    // Unbalanced parens or something weird —
                    // don't rewrite this occurrence.  Fall
                    // through to the else branch.
                    out.push(bytes[i] as char);
                    i += 1;
                    continue;
                }
            };
            if args.len() != arg_names.len() {
                return Err(LowerError::MacroArityMismatch {
                    name: name.to_owned(),
                    expected: arg_names.len(),
                    got: args.len(),
                });
            }
            // Substitute each `arg_names[i]` in the template
            // with `args[i]`.  Use whole-token substitution so
            // `v0` doesn't accidentally match inside `v01`.
            let mut expanded = replacement.to_owned();
            for (formal, actual) in arg_names.iter().zip(args.iter()) {
                expanded = replace_token(&expanded, formal, actual);
            }
            out.push_str(&expanded);
            i = end_after_close;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    Ok(out)
}

/// After a `name(` was matched at `start`, parse the argument
/// list up to the matching `)`.  Handles nested parens.
/// Returns `(args, index_after_close)`.
fn parse_arg_list(source: &str, start: usize) -> Option<(Vec<String>, usize)> {
    let bytes = source.as_bytes();
    let mut depth = 1i32;
    let mut i = start;
    let mut args = Vec::new();
    let mut current = String::new();
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'(' => {
                depth += 1;
                current.push(c as char);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    args.push(current.trim().to_owned());
                    return Some((args, i + 1));
                }
                current.push(c as char);
            }
            b',' if depth == 1 => {
                args.push(current.trim().to_owned());
                current.clear();
            }
            _ => {
                current.push(c as char);
            }
        }
        i += 1;
    }
    None
}

/// Replace whole-token occurrences of `name` in `source` with
/// `replacement`.  A "token" here is a maximal `[A-Za-z0-9_]+`
/// run; matches at the start-of-string or after a non-identifier
/// byte, and end-of-string or before a non-identifier byte.
fn replace_token(source: &str, name: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let boundary_ok_before = i == 0 || !is_ident_byte(bytes[i - 1]);
        let would_match = boundary_ok_before
            && i + name_bytes.len() <= bytes.len()
            && &bytes[i..i + name_bytes.len()] == name_bytes;
        let boundary_ok_after = would_match
            && (i + name_bytes.len() == bytes.len()
                || !is_ident_byte(bytes[i + name_bytes.len()]));
        if would_match && boundary_ok_after {
            out.push_str(replacement);
            i += name_bytes.len();
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_token_replacement_respects_boundaries() {
        let src = "GLOBAL_ID_0 + GLOBAL_ID_0_OTHER";
        let out = replace_token(src, "GLOBAL_ID_0", "GX");
        assert_eq!(out, "GX + GLOBAL_ID_0_OTHER");
    }

    #[test]
    fn simple_token_replacement_at_end_of_string() {
        let src = "value = GLOBAL_ID_0";
        let out = replace_token(src, "GLOBAL_ID_0", "GX");
        assert_eq!(out, "value = GX");
    }

    #[test]
    fn fnlike_two_args_substituted_positionally() {
        let out = replace_fnlike(
            "x = INIT_FLT2v2(1.0, 2.0);",
            "INIT_FLT2v2",
            &["v0", "v1"],
            "vec2<f32>(v0, v1)",
        )
        .unwrap();
        assert_eq!(out, "x = vec2<f32>(1.0, 2.0);");
    }

    #[test]
    fn fnlike_four_args_handles_nested_calls() {
        // The 3rd arg is itself a function call — parse_arg_list's
        // depth-tracking must not split on its interior comma.
        let out = replace_fnlike(
            "y = INIT_FLT4v4(a, b, f(x, y), d);",
            "INIT_FLT4v4",
            &["v0", "v1", "v2", "v3"],
            "vec4<f32>(v0, v1, v2, v3)",
        )
        .unwrap();
        assert_eq!(out, "y = vec4<f32>(a, b, f(x, y), d);");
    }

    #[test]
    fn fnlike_arity_mismatch_reports_details() {
        let err = replace_fnlike(
            "x = INIT_FLT2v2(a, b, c);",
            "INIT_FLT2v2",
            &["v0", "v1"],
            "vec2<f32>(v0, v1)",
        )
        .unwrap_err();
        assert_eq!(
            err,
            LowerError::MacroArityMismatch {
                name: "INIT_FLT2v2".into(),
                expected: 2,
                got: 3,
            }
        );
    }

    #[test]
    fn parse_fnlike_extracts_args() {
        let (name, args) = parse_fnlike("INIT_FLT4v4(v0, v1, v2, v3)");
        assert_eq!(name, "INIT_FLT4v4");
        assert_eq!(args, vec!["v0", "v1", "v2", "v3"]);

        let (name, args) = parse_fnlike("SUB_GROUP_BROADCAST(V, ID)");
        assert_eq!(name, "SUB_GROUP_BROADCAST");
        assert_eq!(args, vec!["V", "ID"]);

        let (name, args) = parse_fnlike("INIT_FLT4(value)");
        assert_eq!(name, "INIT_FLT4");
        assert_eq!(args, vec!["value"]);
    }

    #[test]
    fn lower_end_to_end_add_kernel_body_f32() {
        // Hand-transcribed body from add.cc's CreateUnequalAdd's
        // non-BATCH branch.  Not the full kernel yet (args.tensor
        // isn't lowered — E.2 handles that), but every DSL macro
        // in this fragment gets substituted.
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int S = GLOBAL_ID_2;\n",
            "  FLT4 src = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
            "}\n",
        );
        let out = lower_to_wgsl(dsl, Precision::F32).unwrap();
        // Header: F32 doesn't need feature enables.
        assert!(!out.contains("enable f16"));
        // MAIN_FUNCTION substituted.
        assert!(out.contains("@compute @workgroup_size"));
        assert!(out.contains("fn main_function"));
        // GLOBAL_ID_[012] → i32(global_invocation_id.[xyz]).
        assert!(out.contains("i32(global_invocation_id.x)"));
        assert!(out.contains("i32(global_invocation_id.y)"));
        assert!(out.contains("i32(global_invocation_id.z)"));
        // FLT4 → vec4<f32>.
        assert!(out.contains("vec4<f32> src"));
        // INIT_FLT4v4(0.0, 0.0, 0.0, 0.0) → vec4<f32>(0.0, 0.0, 0.0, 0.0).
        assert!(out.contains("vec4<f32>(0.0, 0.0, 0.0, 0.0)"));
        // args.<tensor> stays untouched — E.2's job.
        // (No args tokens in this fragment; just prove no regression.)
    }

    #[test]
    fn lower_end_to_end_add_kernel_body_f16() {
        let dsl = "FLT4 src = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);";
        let out = lower_to_wgsl(dsl, Precision::F16).unwrap();
        assert!(out.starts_with("enable f16;"), "F16 must enable the extension");
        assert!(out.contains("vec4<f16> src"));
        assert!(out.contains("vec4<f16>(0.0, 0.0, 0.0, 0.0)"));
    }

    #[test]
    fn lower_leaves_args_tensor_calls_for_e2() {
        let dsl = "args.dst_tensor.Write(src, X, Y, S);";
        let out = lower_to_wgsl(dsl, Precision::F32).unwrap();
        // args.dst_tensor.Write is E.2's territory.  E.1 must
        // preserve it verbatim so E.2 has something to walk.
        assert!(out.contains("args.dst_tensor.Write(src, X, Y, S)"));
    }

    #[test]
    fn lower_substitution_is_deterministic() {
        // Same input → same output, twice.  Guards against a
        // future edit that introduces HashMap iteration or
        // similar nondeterminism.
        let dsl = "FLT4 a = INIT_FLT4v4(1.0, 2.0, 3.0, 4.0);\nint x = GLOBAL_ID_0;";
        let a = lower_to_wgsl(dsl, Precision::F32).unwrap();
        let b = lower_to_wgsl(dsl, Precision::F32).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn lower_subgroup_broadcast_native_strategy() {
        // With NativeSubgroups, SUB_GROUP_BROADCAST(V, ID) →
        // subgroupBroadcast(V, ID) WGSL builtin.
        let dsl = "FLT4 v = SUB_GROUP_BROADCAST(x, 0);";
        let out = lower_to_wgsl_with(
            dsl,
            Precision::F32,
            SubgroupStrategy::NativeSubgroups,
        )
        .unwrap();
        assert!(out.contains("subgroupBroadcast(x, 0)"));
        assert!(out.contains("enable subgroups;"));
    }

    #[test]
    fn lower_subgroup_broadcast_shared_mem_fallback() {
        // With SharedMemFallback (the default), the same DSL
        // expands to a shared-storage read guarded by a barrier.
        let dsl = "FLT4 v = SUB_GROUP_BROADCAST(x, 0);";
        let out = lower_to_wgsl(dsl, Precision::F32).unwrap();
        assert!(
            out.contains("sg_broadcast_buf[0]"),
            "SharedMemFallback: expected sg_broadcast_buf[0], got {out}"
        );
        assert!(
            !out.contains("enable subgroups;"),
            "SharedMemFallback: must NOT enable the extension"
        );
    }
}
