// Bindgen input for cognition-openvino-adapter's `real-runtime`
// feature.  Includes the OpenVINO C API umbrella header; bindgen
// walks the transitive #includes and produces Rust FFI
// declarations for ov_core, ov_model, ov_compiled_model,
// ov_infer_request, ov_tensor, and supporting types.
//
// See docs/spec/cognition-openvino.md §8 — the design originally
// contemplated writing a bespoke `cognition_ov_*` C shim.  In
// practice OpenVINO ships a stable, complete C API upstream, so
// we bindgen it directly and skip the intermediate shim.  If the
// C API surface later needs Cognition-specific glue (e.g. tensor
// zero-copy wrappers per §17), that glue can live in a small
// .cpp shim added here without rewriting the whole binding
// layer.

#include <openvino/c/openvino.h>
