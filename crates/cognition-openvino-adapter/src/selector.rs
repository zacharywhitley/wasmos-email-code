//! §33 Explicit engine selection — the debug-escape-hatch shape
//! callers use to pin engine + device from application code
//! ("`{engine: "openvino", device: "npu"}`" in the spec's
//! JS example).
//!
//! Kept typed and small; the Cognition front-end deserializes
//! its own manifest into this and hands it to the planner.

use crate::DeviceClass;

/// Caller-supplied override of the planner's automatic choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineSelector {
    /// Engine short name — `"openvino"`, `"ort"`, `"tvm"`, or a
    /// custom string when the caller registered one.
    pub engine: String,
    /// Optional device short-name; the caller may pin `"npu"`,
    /// `"gpu"`, `"cpu"` without specifying the concrete plugin
    /// device index. `None` = engine picks its own.
    pub device: Option<DeviceClass>,
}

impl EngineSelector {
    /// Convenience constructor for an engine-only override
    /// (planner still picks the device).
    pub fn engine_only(engine: impl Into<String>) -> Self {
        Self {
            engine: engine.into(),
            device: None,
        }
    }

    /// Convenience constructor for an engine + device-class
    /// override.
    pub fn with_device(engine: impl Into<String>, device: DeviceClass) -> Self {
        Self {
            engine: engine.into(),
            device: Some(device),
        }
    }

    /// Match a selector against a candidate `(engine, device)`
    /// pair. Returns true when the selector allows the pair.
    ///
    /// Semantics:
    /// - `engine` must match exactly.
    /// - `device`: `None` matches any; otherwise must equal.
    pub fn matches(&self, engine: &str, device_class: DeviceClass) -> bool {
        if self.engine != engine {
            return false;
        }
        match self.device {
            None => true,
            Some(cls) => cls == device_class,
        }
    }
}

/// Result of applying a selector to a candidate list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SelectionOutcome<'a, T> {
    /// The selector matched exactly one candidate.
    Match(&'a T),
    /// The selector matched multiple candidates — the caller
    /// should pick, or narrow the selector.
    Multiple(Vec<&'a T>),
    /// Nothing in the candidate list satisfied the selector.
    None,
}

/// Filter a candidate list by an explicit selector.
///
/// `key` extracts the `(engine, device_class)` tuple from a
/// candidate. Callers can then choose `Match(...)` /
/// `Multiple(...)` behaviour.
pub fn apply_selector<'a, T, F>(
    selector: &EngineSelector,
    candidates: &'a [T],
    key: F,
) -> SelectionOutcome<'a, T>
where
    F: Fn(&T) -> (&str, DeviceClass),
{
    let matched: Vec<&T> = candidates
        .iter()
        .filter(|c| {
            let (engine, cls) = key(c);
            selector.matches(engine, cls)
        })
        .collect();
    match matched.len() {
        0 => SelectionOutcome::None,
        1 => SelectionOutcome::Match(matched[0]),
        _ => SelectionOutcome::Multiple(matched),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_only_matches_any_device() {
        let sel = EngineSelector::engine_only("openvino");
        assert!(sel.matches("openvino", DeviceClass::Cpu));
        assert!(sel.matches("openvino", DeviceClass::Gpu));
        assert!(sel.matches("openvino", DeviceClass::Npu));
    }

    #[test]
    fn engine_only_rejects_other_engines() {
        let sel = EngineSelector::engine_only("openvino");
        assert!(!sel.matches("ort", DeviceClass::Cpu));
    }

    #[test]
    fn with_device_pins_class() {
        let sel = EngineSelector::with_device("openvino", DeviceClass::Npu);
        assert!(sel.matches("openvino", DeviceClass::Npu));
        assert!(!sel.matches("openvino", DeviceClass::Cpu));
        assert!(!sel.matches("ort", DeviceClass::Npu));
    }

    #[test]
    fn apply_selector_returns_single_match() {
        let cands: Vec<(&str, DeviceClass)> = vec![
            ("ort", DeviceClass::Cpu),
            ("openvino", DeviceClass::Cpu),
            ("openvino", DeviceClass::Npu),
        ];
        let sel = EngineSelector::with_device("openvino", DeviceClass::Npu);
        let outcome = apply_selector(&sel, &cands, |&(e, c)| (e, c));
        match outcome {
            SelectionOutcome::Match(m) => assert_eq!(*m, ("openvino", DeviceClass::Npu)),
            _ => panic!("expected single match"),
        }
    }

    #[test]
    fn apply_selector_returns_multiple() {
        let cands: Vec<(&str, DeviceClass)> = vec![
            ("openvino", DeviceClass::Cpu),
            ("openvino", DeviceClass::Gpu),
            ("openvino", DeviceClass::Npu),
        ];
        let sel = EngineSelector::engine_only("openvino");
        match apply_selector(&sel, &cands, |&(e, c)| (e, c)) {
            SelectionOutcome::Multiple(m) => assert_eq!(m.len(), 3),
            _ => panic!("expected Multiple"),
        }
    }

    #[test]
    fn apply_selector_returns_none() {
        let cands: Vec<(&str, DeviceClass)> = vec![("ort", DeviceClass::Cpu)];
        let sel = EngineSelector::with_device("openvino", DeviceClass::Npu);
        assert!(matches!(
            apply_selector(&sel, &cands, |&(e, c)| (e, c)),
            SelectionOutcome::None
        ));
    }
}
