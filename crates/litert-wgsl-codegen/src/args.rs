//! E.2: WGSL codegen for the LiteRT argument-descriptor
//! system.
//!
//! Kernels access tensor arguments through a call-form syntax
//! the DSL preprocessor doesn't handle:
//!
//! ```text
//! args.dst_tensor.Write(src, X, Y, S);
//! FLT4 v = args.src_tensor_0.Read(X, Y, S);
//! args.src_tensor_0.SetBatchRef(B);
//! int W = args.dst_tensor.Width();
//! ```
//!
//! The CL backend at `tflite/delegates/gpu/common/task/
//! arguments.cc` walks these calls at load time and rewrites
//! each to backend-specific tensor access (image2d sampler
//! calls on CL, texture calls on Metal, etc.).  This module
//! is the WGSL branch.
//!
//! # Scope of this slice
//!
//! - `args.<tensor>.Read(X, Y, S)` → `textureLoad(<tensor>_tex, ...)`.
//! - `args.<tensor>.Write(v, X, Y, S)` → `textureStore(<tensor>_tex, ..., v)`.
//! - `args.<tensor>.SetBatchRef(B)` → assigns to a local
//!   `<tensor>_batch_ref: i32` — used by the batch dispatch
//!   fragment.
//! - `args.<tensor>.Width()`, `.Height()`, `.Slices()`,
//!   `.Channels()`, `.Batch()` → binding-uniform reads
//!   (`<tensor>_dims.width`, `.height`, etc.).
//!
//! Every tensor declared to the args system produces:
//! - a `@group(0) @binding(N) var <tensor>_tex : texture_storage_2d_array<...>`.
//! - a `@group(0) @binding(N+1) var<uniform> <tensor>_dims : TensorDims`.
//!
//! # Not in scope yet
//!
//! - `args.<name>` for scalar / vector-not-tensor arguments
//!   (bias vectors, scalar hyperparameters).  Follow-on: extend
//!   [`ArgumentKind`] with `Scalar { ty }` and generate uniform
//!   bindings for them.
//! - Argument-set methods like `.WriteLinear(i, v)` that require
//!   linear indexing across a flat buffer.  Ops that use those
//!   paths (some fully_connected variants) will fall back to
//!   the shared-mem reduction until the linear-buffer
//!   descriptor lands.

use std::collections::BTreeMap;

/// Element type + rank of one argument.  Mirrors the subset
/// of `common/task/arguments.h`'s descriptor hierarchy this
/// codegen needs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ArgumentKind {
    /// A 4D BHWDC tensor stored as a
    /// `texture_storage_2d_array` — the CL delegate's default
    /// layout for op inputs / outputs.  `element_ty` is
    /// `"f32"` / `"f16"` etc.
    Tensor { element_ty: String },
    /// A scalar or small-vector uniform arg (bias, hyperparam,
    /// mean/std vector, …).  `wgsl_ty` is the WGSL type
    /// literal (e.g. `"f32"`, `"i32"`, `"vec4<f32>"`).  The
    /// binding is uniform, and callsites like `args.<name>`
    /// or `args.<name>.data()` collapse to the binding name.
    ///
    /// Corresponds to `Int4Descriptor` / `Float4Descriptor` /
    /// `ScalarArgumentDescriptor` in
    /// `common/task/arguments.h`.
    Scalar { wgsl_ty: String },
    /// A flat storage buffer of `element_ty` values (weight
    /// arrays, index tables) accessed as
    /// `args.<name>.Read(i)` / `args.<name>.data()[i]`.
    /// Read-only per bind-group access; ops that need to
    /// write into buffers use the tensor path.
    ///
    /// Corresponds to `BufferDescriptor` in
    /// `common/task/arguments.h`.
    Buffer { element_ty: String },
}

/// One tensor argument declared to a kernel.  `name` is the
/// key used in `args.<name>.Read(...)` etc.; `read_only`
/// distinguishes source (readable) from dest (writable).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArgumentDescriptor {
    pub name: String,
    pub kind: ArgumentKind,
    pub read_only: bool,
}

/// Small tensor-dimension struct WGSL binds as `<name>_dims`.
/// Matches the fields the CL backend exposes on its
/// TensorDescriptor: `Width()`, `Height()`, `Channels()`,
/// `Slices()` (channels / 4, rounded up), `Batch()`.
pub const TENSOR_DIMS_STRUCT: &str = concat!(
    "struct TensorDims {\n",
    "  width : u32,\n",
    "  height : u32,\n",
    "  channels : u32,\n",
    "  slices : u32,\n",
    "  batch : u32,\n",
    "};\n",
);

/// Emit the `@group(0) @binding(N) ...` declarations for
/// every arg.  Layout: bindings are assigned in argument
/// order; tensors consume 2 (tex + dims), scalars consume 1
/// (uniform), buffers consume 1 (storage read-only).  A caller
/// may compute the binding index of arg `i` from
/// `binding_offset(&args[..i])` if introspection is needed.
pub fn emit_bindings(args: &[ArgumentDescriptor]) -> String {
    let mut out = String::new();
    // Only emit the TensorDims struct once, and only if at
    // least one tensor arg is present.
    let any_tensor = args
        .iter()
        .any(|a| matches!(a.kind, ArgumentKind::Tensor { .. }));
    if any_tensor {
        out.push_str(TENSOR_DIMS_STRUCT);
    }
    let mut binding = 0u32;
    for arg in args {
        match &arg.kind {
            ArgumentKind::Tensor { element_ty } => {
                let access = if arg.read_only { "read" } else { "read_write" };
                out.push_str(&format!(
                    "@group(0) @binding({binding}) var {name}_tex : \
                     texture_storage_2d_array<rgba{elt}, {access}>;\n",
                    name = arg.name,
                    elt = element_ty_to_texel_suffix(element_ty),
                    access = access,
                ));
                binding += 1;
                out.push_str(&format!(
                    "@group(0) @binding({binding}) var<uniform> {name}_dims : TensorDims;\n",
                    name = arg.name,
                ));
                binding += 1;
            }
            ArgumentKind::Scalar { wgsl_ty } => {
                out.push_str(&format!(
                    "@group(0) @binding({binding}) var<uniform> {name} : {ty};\n",
                    name = arg.name,
                    ty = wgsl_ty,
                ));
                binding += 1;
            }
            ArgumentKind::Buffer { element_ty } => {
                // Storage buffers are read-only from the shader
                // side in this slice; write access uses a tensor.
                out.push_str(&format!(
                    "@group(0) @binding({binding}) var<storage, read> {name} : \
                     array<{ty}>;\n",
                    name = arg.name,
                    ty = element_ty,
                ));
                binding += 1;
            }
        }
    }
    out
}

/// Compute how many binding slots a slice of arguments
/// consumes.  Handy for callers that want to append custom
/// bindings after the arg-derived ones.
pub fn binding_offset(args: &[ArgumentDescriptor]) -> u32 {
    args.iter()
        .map(|a| match a.kind {
            ArgumentKind::Tensor { .. } => 2,
            ArgumentKind::Scalar { .. } | ArgumentKind::Buffer { .. } => 1,
        })
        .sum()
}

/// Map a WGSL element type like `"f32"` to the
/// `texture_storage_2d_array` texel-format suffix.  Right
/// mapping matters for f16 vs f32 storage; LiteRT's CL
/// delegate uses `rgba` layouts for the 4-channel-slice
/// packing.
fn element_ty_to_texel_suffix(elt: &str) -> &'static str {
    // Simple guard — supported subset today.  Extend when
    // more storage types land (u8 → "8", i8 → "8snorm", etc.).
    match elt {
        "f32" => "32float",
        "f16" => "16float",
        _ => "32float", // conservative default
    }
}

/// Rewrite `args.<tensor>.Method(...)` call sites in the DSL
/// source to WGSL.  Handles the tier-1 method set
/// (`Read`, `Write`, `SetBatchRef`, `Width`, `Height`,
/// `Channels`, `Slices`, `Batch`).
///
/// Runs to a fixed point so nested calls
/// (`args.d.Write(args.s.Read(X,Y,S), X, Y, S)`) rewrite
/// inside-out.  Terminates when a pass makes no change.
///
/// Unknown methods are passed through unchanged so a future
/// method landing doesn't get silently mangled — the shader
/// will fail WGSL validation with a helpful error pointing at
/// the surviving `args.<tensor>.<method>(...)` token.
pub fn rewrite_arg_calls(source: &str, args: &[ArgumentDescriptor]) -> String {
    let mut prev = source.to_owned();
    loop {
        let next = rewrite_arg_calls_once(&prev, args);
        if next == prev {
            return next;
        }
        prev = next;
    }
}

fn rewrite_arg_calls_once(source: &str, args: &[ArgumentDescriptor]) -> String {
    let name_set: BTreeMap<&str, &ArgumentDescriptor> =
        args.iter().map(|a| (a.name.as_str(), a)).collect();
    let mut out = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'a' && starts_with_at(bytes, i, "args.") {
            let after_args = i + "args.".len();
            // Read tensor / scalar / buffer name.
            let (name, end_name) = read_ident(bytes, after_args);
            if end_name > after_args {
                if let Some(arg_desc) = name_set.get(name) {
                    // Method-call form: args.<name>.<method>(...).
                    if end_name < bytes.len() && bytes[end_name] == b'.' {
                        let after_dot = end_name + 1;
                        let (method, end_method) = read_ident(bytes, after_dot);
                        if end_method > after_dot {
                            let (call_args, end_call) = if end_method < bytes.len()
                                && bytes[end_method] == b'('
                            {
                                let start = end_method + 1;
                                match parse_arg_list_local(source, start) {
                                    Some((a, e)) => (Some(a), e),
                                    None => (None, end_method),
                                }
                            } else {
                                (None, end_method)
                            };
                            if let Some(r) = render_arg_call(
                                arg_desc,
                                method,
                                call_args.as_deref(),
                            ) {
                                out.push_str(&r);
                                i = end_call;
                                continue;
                            }
                        }
                    }
                    // Bare form: args.<name> (scalar arg, or
                    // buffer used as a plain array).  Only
                    // valid when the ident isn't followed by a
                    // dot — a dot means a method-call that
                    // must go through render_arg_call.
                    if matches!(
                        arg_desc.kind,
                        ArgumentKind::Scalar { .. } | ArgumentKind::Buffer { .. }
                    ) {
                        out.push_str(name);
                        i = end_name;
                        continue;
                    }
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn starts_with_at(bytes: &[u8], i: usize, prefix: &str) -> bool {
    let p = prefix.as_bytes();
    i + p.len() <= bytes.len() && &bytes[i..i + p.len()] == p
}

fn read_ident(bytes: &[u8], start: usize) -> (&str, usize) {
    let mut e = start;
    while e < bytes.len() && (bytes[e].is_ascii_alphanumeric() || bytes[e] == b'_') {
        e += 1;
    }
    let s = std::str::from_utf8(&bytes[start..e]).unwrap_or("");
    (s, e)
}

fn parse_arg_list_local(source: &str, start: usize) -> Option<(Vec<String>, usize)> {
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
                    if !current.trim().is_empty() || !args.is_empty() {
                        args.push(current.trim().to_owned());
                    }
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

/// Convert one recognized `args.<tensor>.<method>(...)` call
/// to WGSL.  Returns `None` for unknown methods so the
/// surrounding walker can pass the source through.
fn render_arg_call(
    arg: &ArgumentDescriptor,
    method: &str,
    call_args: Option<&[String]>,
) -> Option<String> {
    let name = &arg.name;
    match method {
        "Read" => match &arg.kind {
            ArgumentKind::Tensor { .. } => {
                // args.<name>.Read(X, Y, S) → textureLoad
                let a = call_args?;
                if a.len() != 3 {
                    return None;
                }
                Some(format!(
                    "textureLoad({name}_tex, vec2<i32>({x}, {y}), {s})",
                    x = a[0], y = a[1], s = a[2]
                ))
            }
            ArgumentKind::Buffer { .. } => {
                // args.<buffer>.Read(i) → <buffer>[i].
                let a = call_args?;
                if a.len() != 1 {
                    return None;
                }
                Some(format!("{name}[{}]", a[0]))
            }
            _ => None,
        },
        "Write" => {
            // args.<name>.Write(v, X, Y, S) → textureStore(<name>_tex,
            //                                              vec2<i32>(X, Y), S, v)
            let a = call_args?;
            if a.len() != 4 {
                return None;
            }
            Some(format!(
                "textureStore({name}_tex, vec2<i32>({x}, {y}), {s}, {v})",
                v = a[0], x = a[1], y = a[2], s = a[3]
            ))
        }
        "SetBatchRef" => {
            let a = call_args?;
            if a.len() != 1 {
                return None;
            }
            Some(format!("var {name}_batch_ref : i32 = {b}", b = a[0]))
        }
        "Width" => Some(format!("i32({name}_dims.width)")),
        "Height" => Some(format!("i32({name}_dims.height)")),
        "Channels" => Some(format!("i32({name}_dims.channels)")),
        "Slices" => Some(format!("i32({name}_dims.slices)")),
        "Batch" => Some(format!("i32({name}_dims.batch)")),
        _ => None,
    }
}

/// Substitute the placeholder workgroup-size constants
/// [`crate::defines::wgsl_common_defines`] emits with a
/// concrete `(wx, wy, wz)` triple.  Every op picks its own
/// workgroup size (typically 8x8x1 for image-shape kernels).
pub fn set_workgroup_size(source: &str, wx: u32, wy: u32, wz: u32) -> String {
    source
        .replace("WGSL_GROUP_SIZE_0", &wx.to_string())
        .replace("WGSL_GROUP_SIZE_1", &wy.to_string())
        .replace("WGSL_GROUP_SIZE_2", &wz.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tensor(name: &str, read_only: bool) -> ArgumentDescriptor {
        ArgumentDescriptor {
            name: name.into(),
            kind: ArgumentKind::Tensor { element_ty: "f32".into() },
            read_only,
        }
    }

    #[test]
    fn bindings_lay_out_pairs_of_tex_dims() {
        let args = vec![tensor("src_tensor_0", true), tensor("dst_tensor", false)];
        let out = emit_bindings(&args);
        assert!(out.contains("@group(0) @binding(0) var src_tensor_0_tex"));
        assert!(out.contains("@group(0) @binding(1) var<uniform> src_tensor_0_dims"));
        assert!(out.contains("@group(0) @binding(2) var dst_tensor_tex"));
        assert!(out.contains("@group(0) @binding(3) var<uniform> dst_tensor_dims"));
        // read-only vs read_write access qualifier.
        assert!(out.contains("read>"), "src should be read-only");
        assert!(out.contains("read_write>"), "dst should be read_write");
    }

    #[test]
    fn read_call_rewrites_to_texture_load() {
        let args = vec![tensor("src_tensor_0", true)];
        let out = rewrite_arg_calls(
            "FLT4 v = args.src_tensor_0.Read(X, Y, S);",
            &args,
        );
        assert_eq!(
            out,
            "FLT4 v = textureLoad(src_tensor_0_tex, vec2<i32>(X, Y), S);"
        );
    }

    #[test]
    fn write_call_rewrites_to_texture_store() {
        let args = vec![tensor("dst_tensor", false)];
        let out = rewrite_arg_calls(
            "args.dst_tensor.Write(src, X, Y, S);",
            &args,
        );
        assert_eq!(
            out,
            "textureStore(dst_tensor_tex, vec2<i32>(X, Y), S, src);"
        );
    }

    #[test]
    fn dim_accessors_rewrite_to_uniform_reads() {
        let args = vec![tensor("dst_tensor", false)];
        assert_eq!(
            rewrite_arg_calls("if (X >= args.dst_tensor.Width())", &args),
            "if (X >= i32(dst_tensor_dims.width))"
        );
        assert_eq!(
            rewrite_arg_calls("Y >= args.dst_tensor.Height()", &args),
            "Y >= i32(dst_tensor_dims.height)"
        );
        assert_eq!(
            rewrite_arg_calls("S >= args.dst_tensor.Slices()", &args),
            "S >= i32(dst_tensor_dims.slices)"
        );
        assert_eq!(
            rewrite_arg_calls("B = args.dst_tensor.Batch()", &args),
            "B = i32(dst_tensor_dims.batch)"
        );
    }

    #[test]
    fn set_batch_ref_becomes_local_var() {
        let args = vec![tensor("src_tensor_0", true)];
        let out = rewrite_arg_calls("args.src_tensor_0.SetBatchRef(B);", &args);
        assert_eq!(out, "var src_tensor_0_batch_ref : i32 = B;");
    }

    #[test]
    fn unknown_method_passes_through() {
        // If a future method lands (WriteLinear, ReadFromBuffer,
        // …) the walker preserves it verbatim so WGSL validation
        // fires a helpful error rather than silently mis-lowering.
        let args = vec![tensor("dst_tensor", false)];
        let src = "args.dst_tensor.WriteLinear(i, v);";
        assert_eq!(rewrite_arg_calls(src, &args), src);
    }

    #[test]
    fn unknown_tensor_passes_through() {
        let args = vec![tensor("dst_tensor", false)];
        let src = "args.mystery.Read(X, Y, S)";
        assert_eq!(rewrite_arg_calls(src, &args), src);
    }

    #[test]
    fn multiple_calls_in_one_line() {
        let args = vec![tensor("s", true), tensor("d", false)];
        let out = rewrite_arg_calls(
            "args.d.Write(args.s.Read(X, Y, S), X, Y, S);",
            &args,
        );
        assert!(out.contains("textureStore(d_tex,"));
        assert!(out.contains("textureLoad(s_tex,"));
    }

    #[test]
    fn workgroup_size_placeholders_get_substituted() {
        let src =
            "@compute @workgroup_size(WGSL_GROUP_SIZE_0, WGSL_GROUP_SIZE_1, WGSL_GROUP_SIZE_2)";
        assert_eq!(
            set_workgroup_size(src, 8, 8, 1),
            "@compute @workgroup_size(8, 8, 1)"
        );
    }

    #[test]
    fn scalar_arg_emits_uniform_binding() {
        let args = vec![ArgumentDescriptor {
            name: "alpha".into(),
            kind: ArgumentKind::Scalar { wgsl_ty: "f32".into() },
            read_only: true,
        }];
        let out = emit_bindings(&args);
        assert!(out.contains("@group(0) @binding(0) var<uniform> alpha : f32;"));
        // No TensorDims struct emitted when no tensor args.
        assert!(!out.contains("struct TensorDims"));
    }

    #[test]
    fn scalar_arg_callsite_collapses_to_binding_name() {
        let args = vec![ArgumentDescriptor {
            name: "alpha".into(),
            kind: ArgumentKind::Scalar { wgsl_ty: "f32".into() },
            read_only: true,
        }];
        let out = rewrite_arg_calls("FLT4 v = args.alpha * src;", &args);
        assert_eq!(out, "FLT4 v = alpha * src;");
    }

    #[test]
    fn buffer_arg_emits_storage_binding() {
        let args = vec![ArgumentDescriptor {
            name: "weights".into(),
            kind: ArgumentKind::Buffer { element_ty: "f32".into() },
            read_only: true,
        }];
        let out = emit_bindings(&args);
        assert!(out.contains(
            "@group(0) @binding(0) var<storage, read> weights : array<f32>;"
        ));
    }

    #[test]
    fn buffer_arg_read_call_becomes_index_expr() {
        let args = vec![ArgumentDescriptor {
            name: "weights".into(),
            kind: ArgumentKind::Buffer { element_ty: "f32".into() },
            read_only: true,
        }];
        let out = rewrite_arg_calls("FLT v = args.weights.Read(i);", &args);
        assert_eq!(out, "FLT v = weights[i];");
    }

    #[test]
    fn mixed_args_lay_out_bindings_sequentially() {
        let args = vec![
            tensor("src", true),                    // consumes 0 + 1
            ArgumentDescriptor {                    // consumes 2
                name: "alpha".into(),
                kind: ArgumentKind::Scalar { wgsl_ty: "f32".into() },
                read_only: true,
            },
            ArgumentDescriptor {                    // consumes 3
                name: "biases".into(),
                kind: ArgumentKind::Buffer { element_ty: "f32".into() },
                read_only: true,
            },
            tensor("dst", false),                   // consumes 4 + 5
        ];
        let out = emit_bindings(&args);
        assert!(out.contains("@group(0) @binding(0) var src_tex"));
        assert!(out.contains("@group(0) @binding(1) var<uniform> src_dims"));
        assert!(out.contains("@group(0) @binding(2) var<uniform> alpha : f32;"));
        assert!(out.contains("@group(0) @binding(3) var<storage, read> biases"));
        assert!(out.contains("@group(0) @binding(4) var dst_tex"));
        assert!(out.contains("@group(0) @binding(5) var<uniform> dst_dims"));
        assert_eq!(binding_offset(&args), 6);
    }

    #[test]
    fn binding_offset_matches_layout() {
        assert_eq!(binding_offset(&[]), 0);
        assert_eq!(binding_offset(&[tensor("t", true)]), 2);
        assert_eq!(
            binding_offset(&[ArgumentDescriptor {
                name: "s".into(),
                kind: ArgumentKind::Scalar { wgsl_ty: "f32".into() },
                read_only: true,
            }]),
            1
        );
        assert_eq!(
            binding_offset(&[ArgumentDescriptor {
                name: "b".into(),
                kind: ArgumentKind::Buffer { element_ty: "f32".into() },
                read_only: true,
            }]),
            1
        );
    }

    #[test]
    fn f16_element_ty_maps_to_16float_texel() {
        let args = vec![ArgumentDescriptor {
            name: "src".into(),
            kind: ArgumentKind::Tensor { element_ty: "f16".into() },
            read_only: true,
        }];
        let out = emit_bindings(&args);
        assert!(
            out.contains("rgba16float"),
            "f16 must emit rgba16float texel: got {out}"
        );
    }
}
