//! Calibration and confidence metadata (§10, §22).
//!
//! A raw softmax over candidate logits is a probability
//! distribution in the mathematical sense, but it is not
//! typically **calibrated** — the model's confidence at
//! `p = 0.9` does not match its empirical accuracy at that
//! level.  Real applications route by threshold, so the
//! distribution's calibration shape is load-bearing.
//!
//! Rather than have every backend claim `Calibration::None`
//! or pretend to be calibrated, this crate makes the
//! calibration shape a first-class field on
//! [`crate::Capabilities`].  Consumers can then decide
//! whether to trust the numbers, apply a post-hoc fixup, or
//! reach for a different model.

/// Calibration state a model advertises about its output
/// distributions (§10).
///
/// - `None` is the honest default when a backend does no
///   post-hoc adjustment (e.g. raw candidate-logits softmax
///   over a generic base LLM).
/// - `Temperature { t }` scales logits by `1/t` before the
///   softmax; `t > 1` flattens, `t < 1` sharpens.
/// - `Platt { a, b }` fits `1/(1 + exp(a·x + b))` on a held-
///   out set; typically for binary judge heads.
/// - `Isotonic` is monotone piecewise-linear over a lookup
///   table; the table is data owned by the backend, not
///   carried here — this variant just names the method.
/// - `ModelNative` covers heads specifically trained to emit
///   calibrated probabilities (Open-Jev's decision head with
///   calibration loss, remote Jev endpoints).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Calibration {
    None,
    Temperature { t: f64 },
    Platt { a: f64, b: f64 },
    Isotonic,
    ModelNative,
}

impl Calibration {
    /// True when the backend claims to produce probabilities
    /// meaningful to threshold against directly.  A caller
    /// that needs calibrated numbers for gating can gate on
    /// this without inspecting the variant.
    pub fn is_calibrated(&self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Method the backend used (or would use) to derive
/// calibrated probabilities from raw model output.  Recorded
/// as a stable identifier so calibration curves can be
/// evaluated apples-to-apples across sessions (§10).
///
/// Distinct from [`Calibration`] itself: `CalibrationMethod`
/// is the recipe name, `Calibration` is the parameters after
/// fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalibrationMethod {
    None,
    Temperature,
    Platt,
    Isotonic,
    ModelNative,
}

/// Method for deriving a scalar confidence score from a
/// distribution (§22).  A model that does not advertise its
/// method may not have `confidence` filled in on results —
/// this crate never manufactures one silently.
///
/// - `TopProbability`: `max_i p_i`.  Cheapest, most familiar.
/// - `Margin`: `p_(1) - p_(2)` — sensitive when a runner-up
///   is close.
/// - `Entropy`: `-Σ p_i log p_i` — full-distribution shape;
///   good default for score / judge outputs.
/// - `ModelNative`: the backend emits its own confidence
///   number (Open-Jev calibration head, remote endpoint).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfidenceMethod {
    TopProbability,
    Margin,
    Entropy,
    ModelNative,
}
