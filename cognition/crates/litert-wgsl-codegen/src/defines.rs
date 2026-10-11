//! WGSL analogues of the CL `#define` macros the LiteRT
//! DSL uses.
//!
//! Direct 1:1 with
//! `tflite/delegates/gpu/cl/cl_operation.cc:GetCommonOpenCLDefines`,
//! captured 2026-09-09.  Every macro name matches the DSL; the
//! substitution values are WGSL constructs instead of CL C.

/// Precision mode a kernel is compiled for.  Same three
/// modes the CL backend supports (`CalculationsPrecision`
/// in `common/precision.h`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Precision {
    /// All arithmetic + storage in f32.  Default.
    F32,
    /// All arithmetic + storage in f16.  Requires
    /// `enable f16;` at the top of the generated WGSL.
    F16,
    /// Storage in f16, accumulation in f32.  The
    /// "half storage, float accumulate" mixed-precision
    /// mode the CL backend calls `F32_F16`.
    F32F16,
}

/// Strategy for lowering `SUB_GROUP_*` DSL macros.  Kernels
/// that use subgroup ops need to choose one at compile time
/// per the target WebGPU implementation's capabilities.
///
/// See `docs/litert-cl-kernel-inventory.md` for which kernels
/// actually reach these macros (`softmax1x1.cc`,
/// `mean_stddev_normalization.cc`, `reduce.cc`); most tier-1
/// kernels don't use subgroup ops at all.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubgroupStrategy {
    /// Emit WGSL subgroup builtins (`subgroupBroadcast`,
    /// `subgroupInvocationId`).  Requires the WebGPU
    /// implementation to expose the `"subgroups"` feature
    /// (behind a Chrome feature flag as of late 2025).  The
    /// generated shader header includes `enable subgroups;`.
    /// Pick this when the target device advertises support.
    NativeSubgroups,
    /// Fall back to shared-memory reduction primitives.
    /// `SUB_GROUP_BROADCAST(V, ID)` and `SUB_GROUP_LOCAL_ID`
    /// are rewritten to reference workgroup-scope shared
    /// storage the kernel author must set up explicitly
    /// (typically via `LOCAL_ID_0` + `LOCAL_MEM_BARRIER` +
    /// `var<workgroup>` array).
    ///
    /// This makes any kernel that uses `SUB_GROUP_*` semi-
    /// broken until it also grows the shared-mem-reduction
    /// scaffold; that's a per-kernel change beyond this
    /// codegen's scope.  The tier-1 kernel that hits this
    /// (`reduce.cc`) already carries a shared-mem fallback
    /// on the CL side — Path E.5 wires it up.
    SharedMemFallback,
}

impl Default for SubgroupStrategy {
    fn default() -> Self {
        // Portable default — the shim fires whenever a kernel
        // needs subgroup ops and the target doesn't advertise
        // them.  Callers explicitly opt in to NativeSubgroups
        // when the device supports the extension.
        Self::SharedMemFallback
    }
}

/// A single `#define NAME REPLACEMENT` pair.  `name` is
/// matched as a whole token in the DSL source; `replacement`
/// is the WGSL text substituted in place.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WgslDefine {
    pub name: &'static str,
    pub replacement: String,
}

impl WgslDefine {
    fn s(name: &'static str, repl: &str) -> Self {
        Self { name, replacement: repl.to_owned() }
    }
}

/// Assemble the full WGSL define table for a given precision.
///
/// Analogue of `GetCommonOpenCLDefines(precision)` — same set
/// of macro names, WGSL replacements.
///
/// Notes on the mapping:
///
/// - `GLOBAL_ID_n` → `global_invocation_id.n` in WGSL.  The
///   dispatch entry point takes
///   `@builtin(global_invocation_id) gid: vec3<u32>` so
///   `GLOBAL_ID_0` becomes a `u32`; the DSL treats these as
///   `int`, so we cast via `i32(...)`.
/// - `LOCAL_ID_n` → `i32(local_invocation_id.n)`.
/// - `GROUP_ID_n` → `i32(workgroup_id.n)`.
/// - `GROUP_SIZE_n` — WGSL knows the workgroup size at compile
///   time via the `@workgroup_size(...)` attribute.  We emit
///   `WGSL_GROUP_SIZE_n` placeholder constants that the
///   argument-codegen slice (E.2) rewrites once workgroup
///   dimensions are picked.
/// - `LOCAL_MEM_BARRIER` / `SIMD_LOCAL_MEM_BARRIER` →
///   `workgroupBarrier()`.
/// - `SUB_GROUP_LOCAL_ID` / `SUB_GROUP_BROADCAST` — WGSL
///   subgroup ops sit behind an experimental extension.  We
///   emit `subgroupBroadcast(v, id)` / `subgroupInvocationId()`
///   and note in `docs/litert-cl-kernel-inventory.md` that
///   kernels using these require the `enable subgroups;`
///   extension at Chrome/Wgpu emit time.
/// - `MAIN_FUNCTION` → the `@compute @workgroup_size(WX,WY,WZ)
///   fn main_function(@builtin(global_invocation_id) …)`
///   preamble.  Actual workgroup size is chosen by the
///   argument-codegen slice; for now emit a `@workgroup_size(1)`
///   placeholder that E.2 rewrites.
/// - `INIT_FLT4v4(v0,v1,v2,v3)` → `vec4<f32>(v0,v1,v2,v3)`
///   under F32; `vec4<f16>(...)` under F16.
/// - `TO_FLT4` / `TO_ACCUM_FLT4` → `vec4<f32>(...)` /
///   `vec4<f16>(...)` conversion constructors.
/// - `#pragma OPENCL EXTENSION cl_khr_3d_image_writes : enable`
///   — WGSL has no analogous pragma; `texture_storage_2d` /
///   `texture_storage_3d` support is baseline.  Emitted as an
///   empty define so the surface text still substitutes.
pub fn wgsl_common_defines(precision: Precision) -> Vec<WgslDefine> {
    let mut d = Vec::new();

    // Thread-indexing.
    d.push(WgslDefine::s("GLOBAL_ID_0", "i32(global_invocation_id.x)"));
    d.push(WgslDefine::s("GLOBAL_ID_1", "i32(global_invocation_id.y)"));
    d.push(WgslDefine::s("GLOBAL_ID_2", "i32(global_invocation_id.z)"));
    d.push(WgslDefine::s("LOCAL_ID_0", "i32(local_invocation_id.x)"));
    d.push(WgslDefine::s("LOCAL_ID_1", "i32(local_invocation_id.y)"));
    d.push(WgslDefine::s("LOCAL_ID_2", "i32(local_invocation_id.z)"));
    d.push(WgslDefine::s("GROUP_ID_0", "i32(workgroup_id.x)"));
    d.push(WgslDefine::s("GROUP_ID_1", "i32(workgroup_id.y)"));
    d.push(WgslDefine::s("GROUP_ID_2", "i32(workgroup_id.z)"));

    // Workgroup dimension placeholders — E.2 rewrites when the
    // op picks a workgroup size.
    d.push(WgslDefine::s("GROUP_SIZE_0", "WGSL_GROUP_SIZE_0"));
    d.push(WgslDefine::s("GROUP_SIZE_1", "WGSL_GROUP_SIZE_1"));
    d.push(WgslDefine::s("GROUP_SIZE_2", "WGSL_GROUP_SIZE_2"));

    // Subgroup ops — mapping picked by SubgroupStrategy via
    // the sibling `wgsl_common_defines_with` overload.  This
    // default keeps the NativeSubgroups behavior; callers who
    // want the shared-mem fallback use the ..._with variant.
    d.push(WgslDefine::s("SUB_GROUP_LOCAL_ID", "subgroupInvocationId()"));
    d.push(WgslDefine::s(
        "SUB_GROUP_BROADCAST(V, ID)",
        "subgroupBroadcast(V, ID)",
    ));

    // Barriers.
    d.push(WgslDefine::s("SIMD_LOCAL_MEM_BARRIER", "workgroupBarrier()"));
    d.push(WgslDefine::s("LOCAL_MEM_BARRIER", "workgroupBarrier()"));

    // Main function preamble.  Placeholder workgroup size (1,1,1)
    // gets rewritten by E.2 when the op picks its dispatch shape.
    d.push(WgslDefine::s(
        "MAIN_FUNCTION",
        "@compute @workgroup_size(WGSL_GROUP_SIZE_0, WGSL_GROUP_SIZE_1, WGSL_GROUP_SIZE_2) \
         fn main_function",
    ));

    // Float constructors (precision-independent).
    d.push(WgslDefine::s("INIT_FLOAT(value)", "f32(value)"));
    d.push(WgslDefine::s("INIT_FLOAT2(value)", "vec2<f32>(value)"));
    d.push(WgslDefine::s("INIT_FLOAT2v2(v0, v1)", "vec2<f32>(v0, v1)"));
    d.push(WgslDefine::s("INIT_FLOAT3(value)", "vec3<f32>(value)"));
    d.push(WgslDefine::s(
        "INIT_FLOAT3v3(v0, v1, v2)",
        "vec3<f32>(v0, v1, v2)",
    ));
    d.push(WgslDefine::s("INIT_FLOAT4(value)", "vec4<f32>(value)"));
    d.push(WgslDefine::s(
        "INIT_FLOAT4v4(v0, v1, v2, v3)",
        "vec4<f32>(v0, v1, v2, v3)",
    ));
    d.push(WgslDefine::s("INIT_INT(value)", "i32(value)"));
    d.push(WgslDefine::s("INIT_INT2v2(v0, v1)", "vec2<i32>(v0, v1)"));
    d.push(WgslDefine::s(
        "INIT_INT4v4(v0, v1, v2, v3)",
        "vec4<i32>(v0, v1, v2, v3)",
    ));
    d.push(WgslDefine::s("CONVERT_TO_INT4(value)", "vec4<i32>(value)"));

    // Precision-dependent block.
    match precision {
        Precision::F32 => {
            d.push(WgslDefine::s("ACCUM_FLT4", "vec4<f32>"));
            d.push(WgslDefine::s("INIT_ACCUM_FLT4(value)", "vec4<f32>(value)"));
            d.push(WgslDefine::s("FLT", "f32"));
            d.push(WgslDefine::s("FLT2", "vec2<f32>"));
            d.push(WgslDefine::s("FLT3", "vec3<f32>"));
            d.push(WgslDefine::s("FLT4", "vec4<f32>"));
            d.push(WgslDefine::s("TO_FLT4", "vec4<f32>"));
            d.push(WgslDefine::s("TO_ACCUM_TYPE", "vec4<f32>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT", "f32"));
            d.push(WgslDefine::s("TO_ACCUM_FLT2", "vec2<f32>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT3", "vec3<f32>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT4", "vec4<f32>"));
            d.push(WgslDefine::s("INIT_FLT(value)", "f32(value)"));
            d.push(WgslDefine::s("INIT_FLT4(value)", "vec4<f32>(value)"));
            d.push(WgslDefine::s(
                "INIT_FLT4v4(v0, v1, v2, v3)",
                "vec4<f32>(v0, v1, v2, v3)",
            ));
        }
        Precision::F16 => {
            d.push(WgslDefine::s("ACCUM_FLT4", "vec4<f16>"));
            d.push(WgslDefine::s("INIT_ACCUM_FLT4(value)", "vec4<f16>(value)"));
            d.push(WgslDefine::s("FLT", "f16"));
            d.push(WgslDefine::s("FLT2", "vec2<f16>"));
            d.push(WgslDefine::s("FLT3", "vec3<f16>"));
            d.push(WgslDefine::s("FLT4", "vec4<f16>"));
            d.push(WgslDefine::s("TO_FLT4", "vec4<f16>"));
            d.push(WgslDefine::s("TO_ACCUM_TYPE", "vec4<f16>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT", "f16"));
            d.push(WgslDefine::s("TO_ACCUM_FLT2", "vec2<f16>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT3", "vec3<f16>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT4", "vec4<f16>"));
            d.push(WgslDefine::s("INIT_FLT(value)", "f16(value)"));
            d.push(WgslDefine::s("INIT_FLT4(value)", "vec4<f16>(value)"));
            d.push(WgslDefine::s(
                "INIT_FLT4v4(v0, v1, v2, v3)",
                "vec4<f16>(v0, v1, v2, v3)",
            ));
        }
        Precision::F32F16 => {
            // Storage half, accumulate float — mirrors CL's
            // F32_F16 mode.
            d.push(WgslDefine::s("ACCUM_FLT4", "vec4<f32>"));
            d.push(WgslDefine::s("INIT_ACCUM_FLT4(value)", "vec4<f32>(value)"));
            d.push(WgslDefine::s("FLT", "f16"));
            d.push(WgslDefine::s("FLT2", "vec2<f16>"));
            d.push(WgslDefine::s("FLT3", "vec3<f16>"));
            d.push(WgslDefine::s("FLT4", "vec4<f16>"));
            d.push(WgslDefine::s("TO_FLT4", "vec4<f16>"));
            d.push(WgslDefine::s("TO_ACCUM_TYPE", "vec4<f32>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT", "f32"));
            d.push(WgslDefine::s("TO_ACCUM_FLT2", "vec2<f32>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT3", "vec3<f32>"));
            d.push(WgslDefine::s("TO_ACCUM_FLT4", "vec4<f32>"));
            d.push(WgslDefine::s("INIT_FLT(value)", "f16(value)"));
            d.push(WgslDefine::s("INIT_FLT4(value)", "vec4<f16>(value)"));
            d.push(WgslDefine::s(
                "INIT_FLT4v4(v0, v1, v2, v3)",
                "vec4<f16>(v0, v1, v2, v3)",
            ));
        }
    }

    d
}

/// Variant of [`wgsl_common_defines`] that lets the caller
/// pick a [`SubgroupStrategy`].  Same table but the two
/// `SUB_GROUP_*` macros expand to either the native WGSL
/// subgroup builtins or a shared-memory reference form.
///
/// The `NativeSubgroups` output is identical to
/// `wgsl_common_defines`'s.  The `SharedMemFallback` output
/// expands `SUB_GROUP_LOCAL_ID` to `LOCAL_ID_0` (the workgroup-
/// local invocation index — the DSL's own indexing macro
/// already lowered by this table) and
/// `SUB_GROUP_BROADCAST(V, ID)` to a workgroup-scope shared-
/// storage read.  The kernel author writes the sibling shared
/// storage + workgroup barrier; the macro just plugs in the
/// read.
pub fn wgsl_common_defines_with(
    precision: Precision,
    strategy: SubgroupStrategy,
) -> Vec<WgslDefine> {
    let mut d = wgsl_common_defines(precision);
    // Replace subgroup macros per strategy.  Keep the same
    // order in the table so the substitution pass sees a stable
    // shape.
    for def in &mut d {
        match strategy {
            SubgroupStrategy::NativeSubgroups => { /* defaults are already native */ }
            SubgroupStrategy::SharedMemFallback => {
                match def.name {
                    "SUB_GROUP_LOCAL_ID" => {
                        // Same shape as LOCAL_ID_0 — invocation
                        // index within the workgroup.  Kernel
                        // author uses this to index into the
                        // sibling shared storage they must
                        // declare (`var<workgroup> sg_buf : ...`).
                        def.replacement = "i32(local_invocation_id.x)".to_owned();
                    }
                    "SUB_GROUP_BROADCAST(V, ID)" => {
                        // No cross-lane primitive without the
                        // extension — the fallback reads from
                        // a shared-storage slot the author
                        // wrote V to earlier, keyed on ID.
                        // Naming convention: `sg_broadcast_buf[ID]`.
                        // Kernels that want this form must
                        // pre-populate `sg_broadcast_buf`.
                        def.replacement =
                            "(workgroupBarrier(), sg_broadcast_buf[ID])".to_owned();
                    }
                    _ => {}
                }
            }
        }
    }
    d
}

/// Header lines every WGSL shader from this backend emits before
/// the substituted body.  Feature enables + shared type aliases
/// depending on the requested precision + subgroup strategy.
pub fn wgsl_shader_header(precision: Precision) -> String {
    wgsl_shader_header_with(precision, SubgroupStrategy::default())
}

/// Variant of [`wgsl_shader_header`] that includes
/// `enable subgroups;` when [`SubgroupStrategy::NativeSubgroups`]
/// is picked.
pub fn wgsl_shader_header_with(
    precision: Precision,
    strategy: SubgroupStrategy,
) -> String {
    let mut h = String::new();
    match precision {
        Precision::F32 => {
            // No fp16 feature enable required.
        }
        Precision::F16 | Precision::F32F16 => {
            h.push_str("enable f16;\n");
        }
    }
    if let SubgroupStrategy::NativeSubgroups = strategy {
        h.push_str("enable subgroups;\n");
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_defines_include_glob_id_and_flt4() {
        let defs = wgsl_common_defines(Precision::F32);
        let map: std::collections::HashMap<&str, &str> =
            defs.iter().map(|d| (d.name, d.replacement.as_str())).collect();
        assert_eq!(map.get("GLOBAL_ID_0"), Some(&"i32(global_invocation_id.x)"));
        assert_eq!(map.get("FLT4"), Some(&"vec4<f32>"));
        assert_eq!(map.get("ACCUM_FLT4"), Some(&"vec4<f32>"));
        assert_eq!(map.get("TO_FLT4"), Some(&"vec4<f32>"));
    }

    #[test]
    fn f16_defines_switch_element_type() {
        let defs = wgsl_common_defines(Precision::F16);
        let map: std::collections::HashMap<&str, &str> =
            defs.iter().map(|d| (d.name, d.replacement.as_str())).collect();
        assert_eq!(map.get("FLT"), Some(&"f16"));
        assert_eq!(map.get("FLT4"), Some(&"vec4<f16>"));
        assert_eq!(map.get("ACCUM_FLT4"), Some(&"vec4<f16>"));
    }

    #[test]
    fn f32_f16_storage_half_accumulate_float() {
        let defs = wgsl_common_defines(Precision::F32F16);
        let map: std::collections::HashMap<&str, &str> =
            defs.iter().map(|d| (d.name, d.replacement.as_str())).collect();
        assert_eq!(map.get("FLT4"), Some(&"vec4<f16>"), "storage is f16");
        assert_eq!(map.get("ACCUM_FLT4"), Some(&"vec4<f32>"), "accum is f32");
        assert_eq!(map.get("TO_ACCUM_FLT"), Some(&"f32"));
        assert_eq!(map.get("TO_FLT4"), Some(&"vec4<f16>"));
    }

    #[test]
    fn shader_header_enables_f16_only_when_needed() {
        assert_eq!(wgsl_shader_header(Precision::F32), "");
        assert!(wgsl_shader_header(Precision::F16).contains("enable f16;"));
        assert!(wgsl_shader_header(Precision::F32F16).contains("enable f16;"));
    }

    #[test]
    fn every_precision_defines_the_same_macro_names() {
        // Regression guard: if a future edit adds/drops a macro
        // in one precision but not the others, this fires.
        let names_of = |p| {
            wgsl_common_defines(p)
                .into_iter()
                .map(|d| d.name)
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(names_of(Precision::F32), names_of(Precision::F16));
        assert_eq!(names_of(Precision::F32), names_of(Precision::F32F16));
    }

    #[test]
    fn subgroup_and_barrier_macros_present() {
        let defs = wgsl_common_defines(Precision::F32);
        let names: Vec<_> = defs.iter().map(|d| d.name).collect();
        for expected in &[
            "SUB_GROUP_LOCAL_ID",
            "SUB_GROUP_BROADCAST(V, ID)",
            "LOCAL_MEM_BARRIER",
            "SIMD_LOCAL_MEM_BARRIER",
        ] {
            assert!(
                names.contains(expected),
                "macro {expected} missing from define table"
            );
        }
    }
}
