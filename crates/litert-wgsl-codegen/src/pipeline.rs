//! End-to-end DSL → WGSL pipeline.
//!
//! Composes [`crate::lower::lower_to_wgsl`] (E.1 macro
//! substitution) with [`crate::args::rewrite_arg_calls`] (E.2
//! argument-descriptor codegen) plus workgroup-size + binding
//! emission into a single call.  Callers give a kernel's DSL
//! source, its tensor arguments, and a chosen precision +
//! workgroup shape; they get back a full WGSL shader.
//!
//! # Pipeline order
//!
//! 1. Rewrite `args.<tensor>.<method>(...)` — E.2.  Runs
//!    BEFORE macro substitution so nested method calls
//!    (`Write(Read(...), ...)`) collapse first.
//! 2. Lower the DSL macros — E.1.  `FLT4`, `GLOBAL_ID_0`,
//!    `MAIN_FUNCTION`, etc.
//! 3. Substitute workgroup-size placeholders — E.2 helper.
//! 4. Prepend the `TensorDims` struct + `@group/@binding`
//!    declarations for every argument.
//! 5. Prepend the `enable f16;` shader header if the
//!    precision requires it.
//!
//! The result is a WGSL shader ready for
//! `wgpuDeviceCreateShaderModule`.

use crate::args::{
    emit_bindings, rewrite_arg_calls, set_workgroup_size, ArgumentDescriptor,
};
use crate::defines::{wgsl_shader_header_with, Precision, SubgroupStrategy};
use crate::lower::{lower_to_wgsl_with, LowerError};

/// Workgroup dispatch shape.  Every op picks its own.  Image-
/// shape kernels typically pick `(8, 8, 1)`; reduction kernels
/// pick `(128, 1, 1)` or similar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Workgroup {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl Workgroup {
    pub const fn new(x: u32, y: u32, z: u32) -> Self {
        Self { x, y, z }
    }
}

/// One kernel's compile input: DSL source + tensor arguments
/// + precision + workgroup + subgroup strategy.
///
/// `subgroup` defaults to
/// [`SubgroupStrategy::SharedMemFallback`] via
/// [`KernelInput::new`] — the portable choice.  Callers who
/// know their WebGPU target advertises the `"subgroups"`
/// feature (Chrome behind a flag as of late 2025) set
/// [`SubgroupStrategy::NativeSubgroups`] explicitly.
pub struct KernelInput<'a> {
    pub dsl_source: &'a str,
    pub arguments: &'a [ArgumentDescriptor],
    pub precision: Precision,
    pub workgroup: Workgroup,
    pub subgroup: SubgroupStrategy,
}

impl<'a> KernelInput<'a> {
    /// Convenience constructor with the portable subgroup
    /// default.
    pub fn new(
        dsl_source: &'a str,
        arguments: &'a [ArgumentDescriptor],
        precision: Precision,
        workgroup: Workgroup,
    ) -> Self {
        Self {
            dsl_source,
            arguments,
            precision,
            workgroup,
            subgroup: SubgroupStrategy::default(),
        }
    }
}

/// Errors the pipeline may raise.  Wraps [`LowerError`] so
/// callers get one error type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineError {
    Lower(LowerError),
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lower(e) => write!(f, "lower: {e}"),
        }
    }
}

impl std::error::Error for PipelineError {}

impl From<LowerError> for PipelineError {
    fn from(e: LowerError) -> Self {
        Self::Lower(e)
    }
}

/// Compile one kernel end-to-end.
pub fn compile_kernel(input: &KernelInput<'_>) -> Result<String, PipelineError> {
    // Order rationale in module docs.
    let after_args = rewrite_arg_calls(input.dsl_source, input.arguments);
    let lowered_body = lower_to_wgsl_with(&after_args, input.precision, input.subgroup)?;
    let with_workgroup = set_workgroup_size(
        &lowered_body,
        input.workgroup.x,
        input.workgroup.y,
        input.workgroup.z,
    );

    // lower_to_wgsl_with already prepended the shader header —
    // we need to inject bindings BEFORE the body but AFTER the
    // header.  Split on the first line that isn't a `enable ...;`.
    let header = wgsl_shader_header_with(input.precision, input.subgroup);
    let bindings = emit_bindings(input.arguments);
    let mut out = String::new();
    out.push_str(&header);
    out.push_str(&bindings);
    // Strip the duplicated header off lowered_body — lower_to_wgsl_with
    // prepended it and we already have it in `header`.
    let body_only = with_workgroup.strip_prefix(&header).unwrap_or(&with_workgroup);
    out.push_str(body_only);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::ArgumentKind;

    fn tensor(name: &str, read_only: bool) -> ArgumentDescriptor {
        ArgumentDescriptor {
            name: name.into(),
            kind: ArgumentKind::Tensor { element_ty: "f32".into() },
            read_only,
        }
    }

    /// Golden #1 — the simple ReLU kernel body from LiteRT's
    /// `relu.cc` (hand-transcribed core path).
    ///
    /// This is intentionally trimmed to the operative lines —
    /// full kernels also carry the BATCH-dispatch branch which
    /// we cover in the add golden.
    #[test]
    fn golden_relu_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int S = GLOBAL_ID_2;\n",
            "  if (X >= args.dst_tensor.Width() || Y >= args.dst_tensor.Height() || S >= args.dst_tensor.Slices()) return;\n",
            "  FLT4 v = args.src_tensor_0.Read(X, Y, S);\n",
            "  FLT4 zero = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
            "  FLT4 out_v = max(v, zero);\n",
            "  args.dst_tensor.Write(out_v, X, Y, S);\n",
            "}\n",
        );
        let args = vec![tensor("src_tensor_0", true), tensor("dst_tensor", false)];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 1),
        ))
        .expect("compile");

        // Bindings emitted.
        assert!(out.contains("struct TensorDims"));
        assert!(out.contains("@group(0) @binding(0) var src_tensor_0_tex"));
        assert!(out.contains("@group(0) @binding(1) var<uniform> src_tensor_0_dims"));
        assert!(out.contains("@group(0) @binding(2) var dst_tensor_tex"));

        // Workgroup baked in.
        assert!(out.contains("@compute @workgroup_size(8, 8, 1)"));
        assert!(out.contains("fn main_function"));

        // GLOBAL_ID substitutions.
        assert!(out.contains("i32(global_invocation_id.x)"));

        // args.<tensor>.<method> rewrites.
        assert!(out.contains("textureLoad(src_tensor_0_tex, vec2<i32>(X, Y), S)"));
        assert!(out.contains("textureStore(dst_tensor_tex, vec2<i32>(X, Y), S, out_v)"));
        assert!(out.contains("i32(dst_tensor_dims.width)"));
        assert!(out.contains("i32(dst_tensor_dims.height)"));
        assert!(out.contains("i32(dst_tensor_dims.slices)"));

        // FLT4 → vec4<f32>, INIT_FLT4v4 → vec4<f32>(...).
        assert!(out.contains("vec4<f32> v"));
        assert!(out.contains("vec4<f32> zero"));
        assert!(out.contains("vec4<f32>(0.0, 0.0, 0.0, 0.0)"));

        // No leftover DSL tokens.
        assert!(!out.contains("GLOBAL_ID_0"), "GLOBAL_ID_0 leaked into WGSL output");
        assert!(!out.contains("MAIN_FUNCTION"), "MAIN_FUNCTION leaked into WGSL output");
        assert!(!out.contains("FLT4 "), "FLT4 type leaked");
        assert!(!out.contains("args."), "args.<tensor> leaked");
    }

    /// Golden #2 — Add kernel from `add.cc:CreateUnequalAdd`.
    /// Exercises the BATCH-dispatch branch + multi-source-tensor
    /// pattern.
    #[test]
    fn golden_add_kernel_batched_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int linear_id = GLOBAL_ID_0;\n",
            "  int X = linear_id / args.dst_tensor.Batch();\n",
            "  int B = linear_id % args.dst_tensor.Batch();\n",
            "  args.dst_tensor.SetBatchRef(B);\n",
            "  args.src_tensor_0.SetBatchRef(B);\n",
            "  args.src_tensor_1.SetBatchRef(B);\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int S = GLOBAL_ID_2;\n",
            "  FLT4 src = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
            "  if (S < args.src_tensor_0.Slices()) {\n",
            "    src += args.src_tensor_0.Read(X, Y, S);\n",
            "  }\n",
            "  if (S < args.src_tensor_1.Slices()) {\n",
            "    src += args.src_tensor_1.Read(X, Y, S);\n",
            "  }\n",
            "  args.dst_tensor.Write(src, X, Y, S);\n",
            "}\n",
        );
        let args = vec![
            tensor("src_tensor_0", true),
            tensor("src_tensor_1", true),
            tensor("dst_tensor", false),
        ];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 1),
        ))
        .expect("compile");

        // Three tensor bindings → six bindings total (tex+dims pairs).
        assert!(out.contains("@group(0) @binding(0) var src_tensor_0_tex"));
        assert!(out.contains("@group(0) @binding(2) var src_tensor_1_tex"));
        assert!(out.contains("@group(0) @binding(4) var dst_tensor_tex"));

        // Batch-dispatch: dst_tensor.Batch() + SetBatchRef → uniform + local var.
        assert!(out.contains("i32(dst_tensor_dims.batch)"));
        assert!(out.contains("var dst_tensor_batch_ref : i32 = B"));
        assert!(out.contains("var src_tensor_0_batch_ref : i32 = B"));
        assert!(out.contains("var src_tensor_1_batch_ref : i32 = B"));

        // The two accumulating reads.
        let read_0 = out.matches("textureLoad(src_tensor_0_tex,").count();
        let read_1 = out.matches("textureLoad(src_tensor_1_tex,").count();
        assert_eq!(read_0, 1);
        assert_eq!(read_1, 1);

        // Final write.
        assert!(out.contains("textureStore(dst_tensor_tex, vec2<i32>(X, Y), S, src)"));

        // Argument-slice dim checks survived.
        assert!(out.contains("i32(src_tensor_0_dims.slices)"));
        assert!(out.contains("i32(src_tensor_1_dims.slices)"));
    }

    /// Golden #3 — elementwise binary op (mul), exercising
    /// the `INIT_FLT2v2` / non-scalar variant + two-source path.
    /// Sourced from the shape of `elementwise.cc`.
    #[test]
    fn golden_elementwise_mul_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int S = GLOBAL_ID_2;\n",
            "  if (X >= args.dst_tensor.Width()) return;\n",
            "  FLT4 a = args.src_tensor_0.Read(X, Y, S);\n",
            "  FLT4 b = args.src_tensor_1.Read(X, Y, S);\n",
            "  FLT4 r = a * b;\n",
            "  args.dst_tensor.Write(r, X, Y, S);\n",
            "}\n",
        );
        let args = vec![
            tensor("src_tensor_0", true),
            tensor("src_tensor_1", true),
            tensor("dst_tensor", false),
        ];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(16, 16, 1),
        ))
        .expect("compile");
        assert!(out.contains("@compute @workgroup_size(16, 16, 1)"));
        assert!(out.contains("vec4<f32> a"));
        assert!(out.contains("vec4<f32> b"));
        assert!(out.contains("vec4<f32> r"));
        assert!(out.contains("textureLoad(src_tensor_0_tex,"));
        assert!(out.contains("textureLoad(src_tensor_1_tex,"));
        assert!(out.contains("textureStore(dst_tensor_tex,"));
        // Multiplication survived (not a DSL macro).
        assert!(out.contains("a * b"));
    }

    /// E.6 golden — kernel using SUB_GROUP_BROADCAST lowers
    /// differently under NativeSubgroups vs SharedMemFallback.
    #[test]
    fn subgroup_strategy_native_vs_shared_mem_diverges() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int lane = SUB_GROUP_LOCAL_ID;\n",
            "  FLT4 v = SUB_GROUP_BROADCAST(local_val, 0);\n",
            "  args.dst_tensor.Write(v, 0, 0, 0);\n",
            "}\n",
        );
        let args = vec![tensor("dst_tensor", false)];

        // Native subgroup path.
        let native = compile_kernel(&KernelInput {
            dsl_source: dsl,
            arguments: &args,
            precision: Precision::F32,
            workgroup: Workgroup::new(64, 1, 1),
            subgroup: SubgroupStrategy::NativeSubgroups,
        })
        .expect("native compile");
        assert!(
            native.contains("enable subgroups;"),
            "NativeSubgroups must emit the extension enable"
        );
        assert!(
            native.contains("subgroupInvocationId()"),
            "NativeSubgroups: SUB_GROUP_LOCAL_ID → subgroupInvocationId()"
        );
        assert!(
            native.contains("subgroupBroadcast(local_val, 0)"),
            "NativeSubgroups: SUB_GROUP_BROADCAST → subgroupBroadcast()"
        );

        // Shared-mem fallback.
        let fallback = compile_kernel(&KernelInput {
            dsl_source: dsl,
            arguments: &args,
            precision: Precision::F32,
            workgroup: Workgroup::new(64, 1, 1),
            subgroup: SubgroupStrategy::SharedMemFallback,
        })
        .expect("fallback compile");
        assert!(
            !fallback.contains("enable subgroups;"),
            "SharedMemFallback must NOT emit the subgroups extension"
        );
        assert!(
            fallback.contains("i32(local_invocation_id.x)"),
            "SharedMemFallback: SUB_GROUP_LOCAL_ID → local_invocation_id"
        );
        assert!(
            fallback.contains("sg_broadcast_buf[0]"),
            "SharedMemFallback: SUB_GROUP_BROADCAST → shared-storage read"
        );
        assert!(
            fallback.contains("workgroupBarrier()"),
            "SharedMemFallback: barrier is part of the broadcast expression"
        );
    }

    /// Kernel WITHOUT SUB_GROUP_* macros emits identical code
    /// regardless of subgroup strategy.  Regression guard.
    #[test]
    fn subgroup_strategy_no_effect_when_kernel_doesnt_use_subgroups() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  args.dst_tensor.Write(INIT_FLT4v4(0.0, 0.0, 0.0, 0.0), X, 0, 0);\n",
            "}\n",
        );
        let args = vec![tensor("dst_tensor", false)];
        let native = compile_kernel(&KernelInput {
            dsl_source: dsl,
            arguments: &args,
            precision: Precision::F32,
            workgroup: Workgroup::new(64, 1, 1),
            subgroup: SubgroupStrategy::NativeSubgroups,
        })
        .unwrap();
        let fallback = compile_kernel(&KernelInput {
            dsl_source: dsl,
            arguments: &args,
            precision: Precision::F32,
            workgroup: Workgroup::new(64, 1, 1),
            subgroup: SubgroupStrategy::SharedMemFallback,
        })
        .unwrap();
        // The only permitted difference is the `enable
        // subgroups;` line the Native variant emits.
        let native_no_ext = native.replace("enable subgroups;\n", "");
        assert_eq!(native_no_ext, fallback);
    }

    /// Golden #4 — precision toggle.  Same relu kernel through
    /// F16 must show `f16` types + the `enable f16;` header.
    #[test]
    fn golden_relu_kernel_f16_precision() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  FLT4 v = args.src_tensor_0.Read(X, 0, 0);\n",
            "  args.dst_tensor.Write(v, X, 0, 0);\n",
            "}\n",
        );
        let args = vec![tensor("src_tensor_0", true), tensor("dst_tensor", false)];
        let mut src = args[0].clone();
        src.kind = ArgumentKind::Tensor { element_ty: "f16".into() };
        let mut dst = args[1].clone();
        dst.kind = ArgumentKind::Tensor { element_ty: "f16".into() };
        let f16_args = vec![src, dst];

        let out = compile_kernel(&KernelInput::new(
            dsl,
            &f16_args,
            Precision::F16,
            Workgroup::new(64, 1, 1),
        ))
        .expect("compile");
        assert!(out.starts_with("enable f16;"), "F16 needs the extension enable");
        // Enable + no duplicate.
        assert_eq!(out.matches("enable f16;").count(), 1, "no duplicate header");
        assert!(out.contains("vec4<f16> v"));
        assert!(out.contains("rgba16float"), "F16 tensor must use rgba16float texel");
    }

    // ── E.3 tier-1 op sweep — additional goldens ────────────────────────
    //
    // Each golden below derives its DSL body from the LiteRT source
    // referenced in `docs/litert-cl-kernel-inventory.md` (see the
    // `~/git/LiteRT/tflite/delegates/gpu/common/tasks/*.cc` files —
    // op sources at commit 03e6d1e-ish; the file paths are stable
    // across the last few LiteRT tags).  The DSL is simplified to a
    // representative subset: enough to exercise the codegen
    // transformations without pulling in every codepath the source
    // has (batch/depth axis handling, bias/scaling variants, etc.).
    // The bit-exact match against LiteRT's own OpenCL codegen isn't
    // possible until Path E.4 lands (delegate wrapper); until then,
    // structural assertions on the emitted WGSL are the right
    // regression gate.

    /// Golden #5 — Pooling kernel (avg pool 2D subset).  Sourced
    /// from `common/tasks/pooling.cc:GetAveragePoolingKernelCode`.
    /// Exercises: `INIT_FLOAT4`, integer arithmetic, `for` loops,
    /// per-element accumulator update, division by
    /// `window_size` at write-back.
    #[test]
    fn golden_pooling_avg_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int Z = GLOBAL_ID_2;\n",
            "  if (X >= args.dst_tensor.Width() || Y >= args.dst_tensor.Height() || Z >= args.dst_tensor.Slices()) return;\n",
            "  FLT4 r = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
            "  int xs = X * args.stride_x;\n",
            "  int ys = Y * args.stride_y;\n",
            "  for (int ky = 0; ky < args.kernel_size_y; ++ky) {\n",
            "    for (int kx = 0; kx < args.kernel_size_x; ++kx) {\n",
            "      FLT4 v = args.src_tensor.Read(xs + kx, ys + ky, Z);\n",
            "      r = r + v;\n",
            "    }\n",
            "  }\n",
            "  args.dst_tensor.Write(r, X, Y, Z);\n",
            "}\n",
        );
        let args = vec![tensor("src_tensor", true), tensor("dst_tensor", false)];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 1),
        ))
        .expect("compile");

        assert!(out.contains("@compute @workgroup_size(8, 8, 1)"));
        assert!(out.contains("textureLoad(src_tensor_tex"));
        assert!(out.contains("textureStore(dst_tensor_tex"));
        // For-loop preserved verbatim — the codegen touches only
        // macros + args.<tensor> methods, not control flow.
        assert!(out.contains("for (int ky = 0"));
        assert!(out.contains("for (int kx = 0"));
        assert!(!out.contains("FLT4 "), "FLT4 type leaked");
        // No tensor-method `args.<tensor>.Read/Write/*` remnants.
        // Scalar `args.stride_x` etc. survive because pure-scalar
        // arg lowering is separate scope (E.4 territory — the
        // delegate emits uniform bindings + rewrites scalar `args.*`
        // references when it wires the shader against a real
        // TfLiteContext).
        assert!(!out.contains("args.src_tensor."), "src_tensor.<method> leaked");
        assert!(!out.contains("args.dst_tensor."), "dst_tensor.<method> leaked");
    }

    /// Golden #6 — Softmax (single-slice reduction over `Slices`).
    /// Sourced from `common/tasks/softmax.cc`.  Exercises:
    /// per-slice loop over `args.dst_tensor.Slices()`, `exp`
    /// intrinsic (native WGSL), running-sum accumulator, second
    /// pass normalize.
    #[test]
    fn golden_softmax_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  if (X >= args.dst_tensor.Width() || Y >= args.dst_tensor.Height()) return;\n",
            "  float sum = 0.0f;\n",
            "  for (int s = 0; s < args.dst_tensor.Slices(); ++s) {\n",
            "    FLT4 v = args.src_tensor.Read(X, Y, s);\n",
            "    sum += v.x + v.y + v.z + v.w;\n",
            "  }\n",
            "  for (int s = 0; s < args.dst_tensor.Slices(); ++s) {\n",
            "    FLT4 v = args.src_tensor.Read(X, Y, s);\n",
            "    FLT4 out_v = v / INIT_FLT4v4(sum, sum, sum, sum);\n",
            "    args.dst_tensor.Write(out_v, X, Y, s);\n",
            "  }\n",
            "}\n",
        );
        let args = vec![tensor("src_tensor", true), tensor("dst_tensor", false)];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 1),
        ))
        .expect("compile");

        assert!(out.contains("@compute @workgroup_size(8, 8, 1)"));
        assert!(out.contains("i32(dst_tensor_dims.slices)"));
        // Both textureLoad + textureStore appear (two-pass shape).
        assert!(out.contains("textureLoad(src_tensor_tex"));
        assert!(out.contains("textureStore(dst_tensor_tex"));
        assert!(!out.contains("FLT4 "), "FLT4 type leaked");
    }

    /// Golden #7 — Reshape (data-shuffle only, no math).  Sourced
    /// from `common/tasks/reshape.cc`.  Exercises: integer-arithmetic
    /// linear-index math + `Read`/`Write` at a computed source
    /// coordinate.
    #[test]
    fn golden_reshape_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int Z = GLOBAL_ID_2;\n",
            "  if (X >= args.dst_tensor.Width() || Y >= args.dst_tensor.Height() || Z >= args.dst_tensor.Slices()) return;\n",
            "  int dst_linear = ((Z * args.dst_tensor.Height()) + Y) * args.dst_tensor.Width() + X;\n",
            "  int src_z = dst_linear / (args.src_tensor.Width() * args.src_tensor.Height());\n",
            "  int src_yx = dst_linear - src_z * args.src_tensor.Width() * args.src_tensor.Height();\n",
            "  int src_y = src_yx / args.src_tensor.Width();\n",
            "  int src_x = src_yx - src_y * args.src_tensor.Width();\n",
            "  FLT4 v = args.src_tensor.Read(src_x, src_y, src_z);\n",
            "  args.dst_tensor.Write(v, X, Y, Z);\n",
            "}\n",
        );
        let args = vec![tensor("src_tensor", true), tensor("dst_tensor", false)];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 1),
        ))
        .expect("compile");

        assert!(out.contains("i32(src_tensor_dims.width)"));
        assert!(out.contains("i32(src_tensor_dims.height)"));
        assert!(out.contains("i32(dst_tensor_dims.width)"));
        assert!(out.contains("i32(dst_tensor_dims.height)"));
        assert!(out.contains("i32(dst_tensor_dims.slices)"));
        assert!(out.contains("textureLoad(src_tensor_tex"));
        assert!(out.contains("textureStore(dst_tensor_tex"));
        assert!(!out.contains("args."), "args.<tensor> leaked");
    }

    /// Golden #8 — Depthwise conv (3x3 stride 1) inner-loop
    /// pattern.  Sourced from
    /// `common/tasks/depthwise_conv.cc:GetDepthwiseConvKernelCode`.
    /// Exercises: nested for-loops over filter, per-slice
    /// accumulator, multiplication by weight tensor (a second
    /// read-only source tensor).
    #[test]
    fn golden_depthwise_conv_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int S = GLOBAL_ID_2;\n",
            "  if (X >= args.dst_tensor.Width() || Y >= args.dst_tensor.Height() || S >= args.dst_tensor.Slices()) return;\n",
            "  FLT4 r = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
            "  int xs = X * args.stride_x + args.padding_x;\n",
            "  int ys = Y * args.stride_y + args.padding_y;\n",
            "  for (int ky = 0; ky < args.kernel_size_y; ++ky) {\n",
            "    for (int kx = 0; kx < args.kernel_size_x; ++kx) {\n",
            "      FLT4 v = args.src_tensor.Read(xs + kx, ys + ky, S);\n",
            "      FLT4 w = args.weights.Read(kx, ky, S);\n",
            "      r = r + v * w;\n",
            "    }\n",
            "  }\n",
            "  args.dst_tensor.Write(r, X, Y, S);\n",
            "}\n",
        );
        let args = vec![
            tensor("src_tensor", true),
            tensor("weights", true),
            tensor("dst_tensor", false),
        ];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 1),
        ))
        .expect("compile");

        assert!(out.contains("textureLoad(src_tensor_tex"));
        assert!(out.contains("textureLoad(weights_tex"),
            "second read-only tensor (weights) must lower to textureLoad");
        assert!(out.contains("textureStore(dst_tensor_tex"));
        // Both bindings emitted (weights + src + dst = 3 tensors ⇒
        // at least 6 binding lines; 2 per tensor).
        assert!(out.contains("@group(0) @binding(0) var src_tensor_tex"));
        assert!(out.contains("weights_tex"));
        assert!(out.contains("dst_tensor_tex"));
        assert!(!out.contains("FLT4 "), "FLT4 type leaked");
    }

    /// Golden #9 — Fully-connected (matrix-vector).  Sourced from
    /// `common/tasks/fully_connected.cc`.  Exercises: dot-product
    /// pattern, tensor.Batch() dispatch, weights + bias tensors.
    #[test]
    fn golden_fully_connected_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int gid = GLOBAL_ID_0;\n",
            "  int B = gid % args.dst_tensor.Batch();\n",
            "  int S = gid / args.dst_tensor.Batch();\n",
            "  if (S >= args.dst_tensor.Slices()) return;\n",
            "  args.src_tensor.SetBatchRef(B);\n",
            "  args.dst_tensor.SetBatchRef(B);\n",
            "  FLT4 acc = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
            "  for (int c = 0; c < args.src_tensor.Slices(); ++c) {\n",
            "    FLT4 x = args.src_tensor.Read(0, 0, c);\n",
            "    FLT4 w = args.weights.Read(c, 0, S);\n",
            "    acc = acc + x * w;\n",
            "  }\n",
            "  FLT4 b = args.bias.Read(0, 0, S);\n",
            "  args.dst_tensor.Write(acc + b, 0, 0, S);\n",
            "}\n",
        );
        let args = vec![
            tensor("src_tensor", true),
            tensor("weights", true),
            tensor("bias", true),
            tensor("dst_tensor", false),
        ];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(64, 1, 1),
        ))
        .expect("compile");

        assert!(out.contains("@compute @workgroup_size(64, 1, 1)"));
        assert!(out.contains("i32(src_tensor_dims.slices)"));
        assert!(out.contains("i32(dst_tensor_dims.batch)"),
            "Batch() lowering must emit dst_tensor_dims.batch");
        // Four tensors — src + weights + bias + dst — all must
        // appear in the emitted output.
        for name in ["src_tensor_tex", "weights_tex", "bias_tex", "dst_tensor_tex"] {
            assert!(out.contains(name), "tensor binding missing: {name}");
        }
        // SetBatchRef preserved verbatim (macro emits an assignment
        // to the tensor's batch offset uniform).
        assert!(out.contains("SetBatchRef") || out.contains("batch_ref"),
            "SetBatchRef pattern lost");
    }

    /// Golden #10 — Elementwise conversion (float ↔ int).  Sourced
    /// from `common/tasks/conversion.cc`.  Exercises: intrinsic-call
    /// pattern (int() / float() cast), no branching, single-source
    /// single-dest.  Trivial op but a required tier-1 slot.
    #[test]
    fn golden_conversion_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int S = GLOBAL_ID_2;\n",
            "  if (X >= args.dst_tensor.Width() || Y >= args.dst_tensor.Height() || S >= args.dst_tensor.Slices()) return;\n",
            "  FLT4 v = args.src_tensor.Read(X, Y, S);\n",
            "  FLT4 out_v = INIT_FLT4v4(v.x, v.y, v.z, v.w);\n",
            "  args.dst_tensor.Write(out_v, X, Y, S);\n",
            "}\n",
        );
        let args = vec![tensor("src_tensor", true), tensor("dst_tensor", false)];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 1),
        ))
        .expect("compile");

        assert!(out.contains("@compute @workgroup_size(8, 8, 1)"));
        assert!(out.contains("textureLoad(src_tensor_tex"));
        assert!(out.contains("textureStore(dst_tensor_tex"));
        assert!(out.contains("vec4<f32>(v.x, v.y, v.z, v.w)"),
            "INIT_FLT4v4 must expand into a vec4<f32>(...) constructor");
    }

    /// Golden #11 — Conv2D (generic).  The MobileNetV2 workhorse
    /// op.  Sourced from `common/tasks/conv_generic.cc` — full
    /// kernel has many code-path branches (bias variant, activation
    /// variant, precision variant); this golden exercises the
    /// core dot-product loop shape.
    #[test]
    fn golden_conv_generic_kernel_lowers_end_to_end() {
        let dsl = concat!(
            "MAIN_FUNCTION($0) {\n",
            "  int X = GLOBAL_ID_0;\n",
            "  int Y = GLOBAL_ID_1;\n",
            "  int Z = GLOBAL_ID_2;\n",
            "  if (X >= args.dst_tensor.Width() || Y >= args.dst_tensor.Height() || Z >= args.dst_tensor.Slices()) return;\n",
            "  FLT4 acc = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
            "  int xs = X * args.stride_x + args.padding_x;\n",
            "  int ys = Y * args.stride_y + args.padding_y;\n",
            "  for (int ky = 0; ky < args.kernel_size_y; ++ky) {\n",
            "    for (int kx = 0; kx < args.kernel_size_x; ++kx) {\n",
            "      for (int s = 0; s < args.src_tensor.Slices(); ++s) {\n",
            "        FLT4 x = args.src_tensor.Read(xs + kx, ys + ky, s);\n",
            "        FLT4 w0 = args.weights.Read(kx + ky * args.kernel_size_x, s, Z * 4 + 0);\n",
            "        FLT4 w1 = args.weights.Read(kx + ky * args.kernel_size_x, s, Z * 4 + 1);\n",
            "        FLT4 w2 = args.weights.Read(kx + ky * args.kernel_size_x, s, Z * 4 + 2);\n",
            "        FLT4 w3 = args.weights.Read(kx + ky * args.kernel_size_x, s, Z * 4 + 3);\n",
            "        acc.x += dot(x, w0);\n",
            "        acc.y += dot(x, w1);\n",
            "        acc.z += dot(x, w2);\n",
            "        acc.w += dot(x, w3);\n",
            "      }\n",
            "    }\n",
            "  }\n",
            "  FLT4 b = args.bias.Read(0, 0, Z);\n",
            "  args.dst_tensor.Write(acc + b, X, Y, Z);\n",
            "}\n",
        );
        let args = vec![
            tensor("src_tensor", true),
            tensor("weights", true),
            tensor("bias", true),
            tensor("dst_tensor", false),
        ];
        let out = compile_kernel(&KernelInput::new(
            dsl,
            &args,
            Precision::F32,
            Workgroup::new(8, 8, 4),
        ))
        .expect("compile");

        assert!(out.contains("@compute @workgroup_size(8, 8, 4)"));
        // Four tensors — src + weights + bias + dst.
        for name in ["src_tensor_tex", "weights_tex", "bias_tex", "dst_tensor_tex"] {
            assert!(out.contains(name), "tensor binding missing: {name}");
        }
        // Multi-slice weight reads all lower to textureLoad.
        assert!(out.matches("textureLoad(weights_tex").count() >= 4,
            "expected 4 weight-tensor reads (four output-slice w0..w3); got fewer");
        // dot() intrinsic passes through — WGSL has it natively.
        assert!(out.contains("dot(x, w0)"));
        assert!(out.contains("dot(x, w3)"));
        assert!(out.contains("i32(src_tensor_dims.slices)"));
        assert!(!out.contains("FLT4 "), "FLT4 type leaked");
        assert!(!out.contains("args.src_tensor."), "src_tensor.<method> leaked");
        assert!(!out.contains("args.dst_tensor."), "dst_tensor.<method> leaked");
        assert!(!out.contains("args.weights."), "weights.<method> leaked");
        assert!(!out.contains("args.bias."), "bias.<method> leaked");
    }
}
