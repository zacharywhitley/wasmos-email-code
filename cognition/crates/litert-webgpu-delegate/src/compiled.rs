//! Subgraph compilation — take a set of [`OpKernel`]s, compile
//! each through [`litert_wgsl_codegen::compile_kernel`], and
//! bundle the resulting WGSL + binding layouts into a
//! [`CompiledSubgraph`] the C++ delegate consumes at
//! dispatch time.

use litert_wgsl_codegen::{
    binding_offset, compile_kernel, ArgumentDescriptor, KernelInput, Precision,
    PipelineError, SubgroupStrategy, Workgroup,
};
use thiserror::Error;

/// One op's compile input.  Mirrors `litert_wgsl_codegen::
/// KernelInput` but owns its fields so a subgraph can hold a
/// collection.
#[derive(Debug, Clone)]
pub struct OpKernel {
    /// Human-readable op label — flows through to the compiled
    /// module's debug name.  Typically the LiteRT op class
    /// name (`Conv2D`, `DepthwiseConv2D`, ...).
    pub label: String,
    /// DSL source string built by LiteRT's op-emit code
    /// (`common/tasks/<op>.cc:CreateWhatever`).
    pub dsl_source: String,
    /// Tensor / scalar / buffer arguments this op reads/writes.
    pub arguments: Vec<ArgumentDescriptor>,
    /// Precision + workgroup + subgroup strategy — same shape
    /// as `KernelInput`.
    pub precision: Precision,
    pub workgroup: Workgroup,
    pub subgroup: SubgroupStrategy,
}

/// Compile-side errors.  Wraps
/// [`litert_wgsl_codegen::PipelineError`] with per-op context
/// so a failure names the offending op.
#[derive(Debug, Error, Clone)]
pub enum DelegateError {
    #[error("op {label:?}: {source}")]
    OpCompileFailed {
        label: String,
        source: PipelineError,
    },
    #[error("subgraph rejected: no ops")]
    EmptySubgraph,
}

/// One op after WGSL compile.  The dispatch driver picks this
/// up + configures a WebGPU compute pipeline from it.
#[derive(Debug, Clone)]
pub struct CompiledOp {
    /// Op label (from [`OpKernel::label`]) — carried through
    /// so runtime tracing names the source op.
    pub label: String,
    /// The generated WGSL shader.  Feed to
    /// `wgpuDeviceCreateShaderModule`.
    pub wgsl: String,
    /// Number of binding slots this op occupies at
    /// `@group(0)` — the C++ side uses this to shape the
    /// BindGroupLayout.
    pub binding_count: u32,
    /// Dispatch shape — feeds
    /// `wgpuComputePassEncoderDispatchWorkgroups`.  Derived
    /// from [`OpKernel::workgroup`] × the tensor bounds; today
    /// we surface just the workgroup dimensions and let the
    /// C++ side compute the dispatch count from tensor
    /// metadata.
    pub workgroup: Workgroup,
}

/// A compiled subgraph — ordered list of compiled ops plus a
/// stable subgraph id.  The C++ side dispatches ops in this
/// order per inference.
#[derive(Debug, Clone)]
pub struct CompiledSubgraph {
    pub id: u64,
    pub ops: Vec<CompiledOp>,
}

impl CompiledSubgraph {
    /// Convenience: how many compute pipelines the caller has
    /// to construct.
    pub fn pipeline_count(&self) -> usize {
        self.ops.len()
    }
}

/// Compile a whole subgraph.  Fails on the first op that
/// won't compile, preserving the op label in the error.
pub fn compile_subgraph(id: u64, ops: &[OpKernel]) -> Result<CompiledSubgraph, DelegateError> {
    if ops.is_empty() {
        return Err(DelegateError::EmptySubgraph);
    }
    let mut compiled = Vec::with_capacity(ops.len());
    for op in ops {
        let input = KernelInput {
            dsl_source: &op.dsl_source,
            arguments: &op.arguments,
            precision: op.precision,
            workgroup: op.workgroup,
            subgroup: op.subgroup,
        };
        let wgsl = compile_kernel(&input).map_err(|e| DelegateError::OpCompileFailed {
            label: op.label.clone(),
            source: e,
        })?;
        compiled.push(CompiledOp {
            label: op.label.clone(),
            wgsl,
            binding_count: binding_offset(&op.arguments),
            workgroup: op.workgroup,
        });
    }
    Ok(CompiledSubgraph { id, ops: compiled })
}

#[cfg(test)]
mod tests {
    use super::*;
    use litert_wgsl_codegen::ArgumentKind;

    fn tensor(name: &str, read_only: bool) -> ArgumentDescriptor {
        ArgumentDescriptor {
            name: name.into(),
            kind: ArgumentKind::Tensor { element_ty: "f32".into() },
            read_only,
        }
    }

    fn relu_op() -> OpKernel {
        OpKernel {
            label: "ReLU".into(),
            dsl_source: concat!(
                "MAIN_FUNCTION($0) {\n",
                "  int X = GLOBAL_ID_0;\n",
                "  FLT4 v = args.src.Read(X, 0, 0);\n",
                "  FLT4 zero = INIT_FLT4v4(0.0, 0.0, 0.0, 0.0);\n",
                "  args.dst.Write(max(v, zero), X, 0, 0);\n",
                "}\n",
            )
            .into(),
            arguments: vec![tensor("src", true), tensor("dst", false)],
            precision: Precision::F32,
            workgroup: Workgroup::new(64, 1, 1),
            subgroup: SubgroupStrategy::SharedMemFallback,
        }
    }

    fn add_op() -> OpKernel {
        OpKernel {
            label: "Add".into(),
            dsl_source: concat!(
                "MAIN_FUNCTION($0) {\n",
                "  int X = GLOBAL_ID_0;\n",
                "  FLT4 a = args.src_a.Read(X, 0, 0);\n",
                "  FLT4 b = args.src_b.Read(X, 0, 0);\n",
                "  args.dst.Write(a + b, X, 0, 0);\n",
                "}\n",
            )
            .into(),
            arguments: vec![
                tensor("src_a", true),
                tensor("src_b", true),
                tensor("dst", false),
            ],
            precision: Precision::F32,
            workgroup: Workgroup::new(64, 1, 1),
            subgroup: SubgroupStrategy::SharedMemFallback,
        }
    }

    #[test]
    fn compile_single_op_subgraph() {
        let sg = compile_subgraph(1, &[relu_op()]).expect("compile");
        assert_eq!(sg.id, 1);
        assert_eq!(sg.pipeline_count(), 1);
        assert_eq!(sg.ops[0].label, "ReLU");
        assert_eq!(sg.ops[0].binding_count, 4, "2 tensors × (tex + dims) = 4 bindings");
        assert!(sg.ops[0].wgsl.contains("@compute @workgroup_size(64, 1, 1)"));
        assert!(sg.ops[0].wgsl.contains("textureLoad(src_tex,"));
    }

    #[test]
    fn compile_two_op_subgraph_preserves_order() {
        let sg = compile_subgraph(42, &[add_op(), relu_op()]).expect("compile");
        assert_eq!(sg.pipeline_count(), 2);
        assert_eq!(sg.ops[0].label, "Add");
        assert_eq!(sg.ops[1].label, "ReLU");
        // Add has 3 tensors × 2 bindings = 6.
        assert_eq!(sg.ops[0].binding_count, 6);
        // ReLU has 2 tensors × 2 bindings = 4.
        assert_eq!(sg.ops[1].binding_count, 4);
    }

    #[test]
    fn compile_empty_subgraph_rejected() {
        let err = compile_subgraph(0, &[]).unwrap_err();
        assert!(matches!(err, DelegateError::EmptySubgraph));
    }

    #[test]
    fn compile_op_with_bad_dsl_surfaces_label() {
        // Malformed macro invocation: wrong arity on
        // INIT_FLT4v4 should raise MacroArityMismatch.
        let bad = OpKernel {
            label: "BadOp".into(),
            dsl_source: "FLT4 v = INIT_FLT4v4(1.0, 2.0);".into(), // 2 args instead of 4
            arguments: vec![tensor("dst", false)],
            precision: Precision::F32,
            workgroup: Workgroup::new(1, 1, 1),
            subgroup: SubgroupStrategy::default(),
        };
        let err = compile_subgraph(1, &[bad]).unwrap_err();
        match err {
            DelegateError::OpCompileFailed { label, .. } => {
                assert_eq!(label, "BadOp", "error must name the offending op");
            }
            other => panic!("expected OpCompileFailed, got {other:?}"),
        }
    }

    #[test]
    fn compile_wgsl_contains_op_specific_bindings() {
        let sg = compile_subgraph(1, &[relu_op(), add_op()]).unwrap();
        // ReLU emits src + dst.
        assert!(sg.ops[0].wgsl.contains("src_tex"));
        assert!(sg.ops[0].wgsl.contains("dst_tex"));
        // Add emits src_a + src_b + dst.
        assert!(sg.ops[1].wgsl.contains("src_a_tex"));
        assert!(sg.ops[1].wgsl.contains("src_b_tex"));
        assert!(sg.ops[1].wgsl.contains("dst_tex"));
    }
}
