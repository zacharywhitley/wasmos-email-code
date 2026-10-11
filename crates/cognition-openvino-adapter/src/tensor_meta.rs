//! §17–§19 Tensor mapping / metadata / dynamic-shape descriptors.
//!
//! `cognition-runtime::Tensor` already carries the raw payload
//! (element type + shape + bytes) used at inference time. This
//! module adds a **descriptive** layer used at load-time: the
//! signature-view a caller inspects to decide whether a model
//! fits its input pipeline.
//!
//! Populated from `ov_model_get_inputs` /
//! `ov_model_get_outputs` in `real.rs`; the pure-Rust shape
//! lives here so callers can construct + test against the
//! contract without linking the OpenVINO C API.

use crate::DynamicShape;
use cognition_runtime::ElementType;

/// I/O role for a [`TensorSlot`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TensorRole {
    Input,
    Output,
}

/// One input or output tensor slot on a compiled model —
/// preserved fields per spec §18.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TensorSlot {
    /// Whether the slot is an input or output.
    pub role: TensorRole,
    /// The slot's stable name (`ov_port_get_any_name`).
    pub name: String,
    /// Element type as declared by the model (Cognition-side
    /// enum from `cognition-runtime`).
    pub element_type: ElementType,
    /// Shape descriptor — static + dynamic dimensions mixed.
    /// §19 exact-shape mirror.
    pub shape: DynamicShape,
    /// Row-major strides in ELEMENTS (not bytes) if the plugin
    /// exposes them. Rarely needed for OpenVINO's dense tensors
    /// but preserved so a future strided-view backend fits.
    pub strides: Option<Vec<u64>>,
}

impl TensorSlot {
    /// Rank of the tensor (number of dimensions).
    pub fn rank(&self) -> usize {
        self.shape.0.len()
    }

    /// True iff every dimension is static.
    pub fn is_static(&self) -> bool {
        self.shape.is_static()
    }
}

/// Signature of a compiled model — the ordered list of input +
/// output slots exposed at load time. This is the §18 metadata
/// callers can inspect before feeding inputs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelSignature {
    /// Inputs in the order the model declares them.
    pub inputs: Vec<TensorSlot>,
    /// Outputs in the order the model declares them.
    pub outputs: Vec<TensorSlot>,
}

impl ModelSignature {
    /// Build a signature from separate input + output slot
    /// vectors, enforcing role-tags match the position.
    pub fn from_slots(inputs: Vec<TensorSlot>, outputs: Vec<TensorSlot>) -> Result<Self, String> {
        for (i, slot) in inputs.iter().enumerate() {
            if slot.role != TensorRole::Input {
                return Err(format!(
                    "input slot #{i} ({}) is tagged {:?}, expected Input",
                    slot.name, slot.role
                ));
            }
        }
        for (i, slot) in outputs.iter().enumerate() {
            if slot.role != TensorRole::Output {
                return Err(format!(
                    "output slot #{i} ({}) is tagged {:?}, expected Output",
                    slot.name, slot.role
                ));
            }
        }
        Ok(Self { inputs, outputs })
    }

    /// True iff every input has a fully static shape. Useful for
    /// planners that only want to hand out a model to callers
    /// that don't need dynamic-shape support.
    pub fn is_static(&self) -> bool {
        self.inputs.iter().all(TensorSlot::is_static)
            && self.outputs.iter().all(TensorSlot::is_static)
    }

    /// Look up an input slot by name.
    pub fn input(&self, name: &str) -> Option<&TensorSlot> {
        self.inputs.iter().find(|s| s.name == name)
    }

    /// Look up an output slot by name.
    pub fn output(&self, name: &str) -> Option<&TensorSlot> {
        self.outputs.iter().find(|s| s.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dim, DynamicShape};

    fn f32_slot(role: TensorRole, name: &str, dims: Vec<Dim>) -> TensorSlot {
        TensorSlot {
            role,
            name: name.into(),
            element_type: ElementType::F32,
            shape: DynamicShape(dims),
            strides: None,
        }
    }

    #[test]
    fn slot_rank_matches_shape_len() {
        let s = f32_slot(
            TensorRole::Input,
            "input",
            vec![Dim::Fix(1), Dim::Fix(3), Dim::Fix(224), Dim::Fix(224)],
        );
        assert_eq!(s.rank(), 4);
        assert!(s.is_static());
    }

    #[test]
    fn slot_with_dyn_dim_is_not_static() {
        let s = f32_slot(
            TensorRole::Input,
            "input_ids",
            vec![Dim::Dyn { min: Some(1), max: None }, Dim::Fix(512)],
        );
        assert!(!s.is_static());
    }

    #[test]
    fn signature_from_slots_ok_when_roles_match() {
        let sig = ModelSignature::from_slots(
            vec![f32_slot(TensorRole::Input, "x", vec![Dim::Fix(1)])],
            vec![f32_slot(TensorRole::Output, "y", vec![Dim::Fix(1)])],
        )
        .unwrap();
        assert_eq!(sig.inputs.len(), 1);
        assert_eq!(sig.outputs.len(), 1);
        assert!(sig.is_static());
    }

    #[test]
    fn signature_from_slots_rejects_swapped_roles() {
        let err = ModelSignature::from_slots(
            vec![f32_slot(TensorRole::Output, "x", vec![Dim::Fix(1)])],
            vec![f32_slot(TensorRole::Output, "y", vec![Dim::Fix(1)])],
        )
        .unwrap_err();
        assert!(err.contains("expected Input"));
    }

    #[test]
    fn signature_lookup_by_name() {
        let sig = ModelSignature::from_slots(
            vec![
                f32_slot(TensorRole::Input, "input_ids", vec![Dim::Fix(1)]),
                f32_slot(TensorRole::Input, "attention_mask", vec![Dim::Fix(1)]),
            ],
            vec![f32_slot(TensorRole::Output, "logits", vec![Dim::Fix(1)])],
        )
        .unwrap();
        assert_eq!(sig.input("input_ids").map(|s| s.name.as_str()), Some("input_ids"));
        assert!(sig.input("missing").is_none());
        assert!(sig.output("logits").is_some());
    }
}
