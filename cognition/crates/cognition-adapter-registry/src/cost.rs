//! Multi-axis adapter cost record (§13 scoring inputs).
//!
//! The registry stores one [`AdapterCost`] per adapter entry.  The
//! search itself uses only [`AdapterCost::hops`] (implicitly: BFS
//! returns shortest-hop paths); callers apply the full scoring
//! function to rank the returned candidates.

use core::fmt;

/// Fidelity of an adapter — does it preserve information exactly,
/// approximately, or with some loss?  Spec §13 lists this as a
/// scoring input; we surface it as a small enum to keep the cost
/// record composable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Loss {
    /// Bijective conversion (a permute, a cast between equally-wide
    /// dtypes, a re-view).
    None,
    /// Loses some information — a downcast, a channel drop, a
    /// resize that discards spatial detail.
    Lossy,
    /// The loss is caller-configurable (e.g. resize interpolation
    /// mode, quantization bit-width).  Treated as `Lossy` for
    /// ranking; the caller decides whether the specific
    /// configuration is acceptable.
    Configurable,
}

impl fmt::Display for Loss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Loss::None => "none",
            Loss::Lossy => "lossy",
            Loss::Configurable => "configurable",
        })
    }
}

/// Cost attributes for a single adapter — §13 scoring inputs
/// aggregated into one record.
#[derive(Debug, Clone, PartialEq)]
pub struct AdapterCost {
    /// Whether this adapter allocates (a resize allocates; a
    /// permute reuses).
    pub allocates: bool,
    /// Information-preservation classification.
    pub loss: Loss,
    /// Whether this adapter moves the payload between CPU and GPU
    /// address spaces.
    pub crosses_device: bool,
    /// Estimated wall-clock cost in milliseconds on a reference
    /// input (0.0 = "unknown / negligible").  Purely advisory —
    /// the registry does not use this; callers might.
    pub estimated_ms: f32,
}

impl Default for AdapterCost {
    /// Cheap-adapter defaults: no allocation, lossless, same-device,
    /// zero-cost estimate.  Useful for permutes, casts, and re-views.
    fn default() -> Self {
        Self {
            allocates: false,
            loss: Loss::None,
            crosses_device: false,
            estimated_ms: 0.0,
        }
    }
}

impl AdapterCost {
    /// A convenience constructor for the common "allocating resize"
    /// pattern.
    pub fn allocating(estimated_ms: f32) -> Self {
        Self {
            allocates: true,
            loss: Loss::Configurable,
            crosses_device: false,
            estimated_ms,
        }
    }

    /// A convenience constructor for lossless permute/cast/re-view
    /// adapters.
    pub fn permute() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_cost_is_free_permute() {
        let c = AdapterCost::default();
        assert!(!c.allocates);
        assert_eq!(c.loss, Loss::None);
        assert!(!c.crosses_device);
    }

    #[test]
    fn allocating_helper_marks_allocation() {
        let c = AdapterCost::allocating(1.5);
        assert!(c.allocates);
        assert_eq!(c.loss, Loss::Configurable);
        assert!((c.estimated_ms - 1.5).abs() < f32::EPSILON);
    }
}
