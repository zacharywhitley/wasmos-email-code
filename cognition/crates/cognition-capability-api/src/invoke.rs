//! Generic invocation escape hatch — spec §26.
//!
//! The 11-op capability algebra covers 90-95% of models.  Some
//! research models don't fit — an odd input tuple, a bespoke
//! output structure, a control flow that doesn't map to any single
//! operation.  Do not distort the API to accommodate every such
//! model.  Route them through the generic invoke surface here:
//!
//! ```rust
//! use cognition_capability_api::invoke::{
//!     InvocationOptions, NamedInputs, NamedValue,
//! };
//! use cognition_capability_api::value::Text;
//!
//! let inputs = NamedInputs::default()
//!     .with("prompt", Text { content: "hi".into(), language: None }.into());
//! let _opts = InvocationOptions::default();
//! // Caller then hands (model, inputs, opts) to whatever
//! // resolver + adapter chain the runtime exposes.
//! assert_eq!(inputs.len(), 1);
//! ```
//!
//! `NamedInputs` / `NamedOutputs` deliberately avoid a "wrap a
//! HashMap" pattern — insertion order matters for positional
//! adapters, and callers occasionally repeat a slot name for
//! variadic operations.  Both are backed by an ordered vec of
//! `NamedValue` entries.

use serde::{Deserialize, Serialize};

use crate::value::Value;

/// A named ([`NamedValue::name`]) + typed value pair.  Insertion
/// order into a [`NamedInputs`] / [`NamedOutputs`] is preserved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedValue {
    /// Slot name, kebab-case by convention.
    pub name: String,
    /// The value.
    pub value: Value,
}

impl NamedValue {
    /// Constructor.
    pub fn new(name: impl Into<String>, value: Value) -> Self {
        NamedValue {
            name: name.into(),
            value,
        }
    }
}

/// Ordered collection of typed input values, addressable by slot
/// name.  Preserves insertion order — variadic operations
/// (multi-image `GENERATE`, multi-prompt `EMBED`) rely on it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NamedInputs(Vec<NamedValue>);

impl NamedInputs {
    /// Empty collection.
    pub fn new() -> Self {
        NamedInputs(Vec::new())
    }

    /// Insert a slot at the end.  Chainable.
    #[must_use]
    pub fn with(mut self, name: impl Into<String>, value: Value) -> Self {
        self.0.push(NamedValue::new(name, value));
        self
    }

    /// Insert a slot at the end (non-chainable).
    pub fn push(&mut self, name: impl Into<String>, value: Value) {
        self.0.push(NamedValue::new(name, value));
    }

    /// Number of slots.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `true` when there are no slots.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterator over slots in insertion order.
    pub fn iter(&self) -> core::slice::Iter<'_, NamedValue> {
        self.0.iter()
    }

    /// Look up the first slot with the given name.  Returns
    /// `None` if the name isn't present.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0
            .iter()
            .find(|nv| nv.name == name)
            .map(|nv| &nv.value)
    }

    /// Iterator over all slots with the given name (variadic
    /// operations may bind a slot name multiple times).
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Value> {
        self.0
            .iter()
            .filter(move |nv| nv.name == name)
            .map(|nv| &nv.value)
    }

    /// Raw view of the underlying slot vector.
    pub fn as_slice(&self) -> &[NamedValue] {
        &self.0
    }
}

impl IntoIterator for NamedInputs {
    type Item = NamedValue;
    type IntoIter = std::vec::IntoIter<NamedValue>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a NamedInputs {
    type Item = &'a NamedValue;
    type IntoIter = core::slice::Iter<'a, NamedValue>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl From<Vec<NamedValue>> for NamedInputs {
    fn from(v: Vec<NamedValue>) -> Self {
        NamedInputs(v)
    }
}

/// Ordered collection of typed output values from a generic
/// invocation.  Same slot semantics as [`NamedInputs`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NamedOutputs(Vec<NamedValue>);

impl NamedOutputs {
    /// Empty collection.
    pub fn new() -> Self {
        NamedOutputs(Vec::new())
    }

    /// Push a slot.
    pub fn push(&mut self, name: impl Into<String>, value: Value) {
        self.0.push(NamedValue::new(name, value));
    }

    /// Slot count.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `true` when there are no slots.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterator over slots in insertion order.
    pub fn iter(&self) -> core::slice::Iter<'_, NamedValue> {
        self.0.iter()
    }

    /// Look up the first slot with the given name.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0
            .iter()
            .find(|nv| nv.name == name)
            .map(|nv| &nv.value)
    }

    /// Raw view.
    pub fn as_slice(&self) -> &[NamedValue] {
        &self.0
    }
}

impl From<Vec<NamedValue>> for NamedOutputs {
    fn from(v: Vec<NamedValue>) -> Self {
        NamedOutputs(v)
    }
}

/// Options threaded through a generic invocation.  Parameters are
/// carried as a JSON-shaped map so this struct doesn't churn as
/// individual operations grow parameters; the resolver + adapter
/// layers destructure the map against the target capability's
/// [`crate::descriptor::ParameterSchema`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvocationOptions {
    /// Parameter payload — JSON-shaped so the schema can grow
    /// without churning this struct.  Empty by default.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub parameters: serde_json::Map<String, serde_json::Value>,
    /// Provider hint — when set, the resolver prefers this
    /// execution provider family (`"ort"`, `"tvm"`, `"litert"`,
    /// `"executorch"`, `"llama-cpp"`, `"webgpu"`, `"coreml"`,
    /// `"wasm"`).  Not authoritative — resolver may fall through
    /// if the hinted provider can't satisfy the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_hint: Option<String>,
    /// Device hint — same shape as `provider_hint` but for device
    /// selection (`"cpu"`, `"gpu"`, `"npu"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_hint: Option<String>,
    /// Streaming preference.  When `Some(true)`, the caller opts
    /// into streaming events; `Some(false)` forces buffered
    /// output; `None` leaves the choice to the adapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
}

/// Convenience — build [`InvocationOptions`] with a single
/// parameter entry.  Chainable.
impl InvocationOptions {
    /// Set / overwrite one parameter entry.
    #[must_use]
    pub fn with_param(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
        self.parameters.insert(key.into(), value);
        self
    }

    /// Set the provider hint.
    #[must_use]
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider_hint = Some(provider.into());
        self
    }

    /// Set the device hint.
    #[must_use]
    pub fn with_device(mut self, device: impl Into<String>) -> Self {
        self.device_hint = Some(device.into());
        self
    }

    /// Request streaming.
    #[must_use]
    pub fn streaming(mut self) -> Self {
        self.stream = Some(true);
        self
    }

    /// Request buffered output (opt out of streaming).
    #[must_use]
    pub fn buffered(mut self) -> Self {
        self.stream = Some(false);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Text, Value};

    fn text_value(content: &str) -> Value {
        Text {
            content: content.into(),
            language: None,
        }
        .into()
    }

    #[test]
    fn named_inputs_preserves_insertion_order() {
        let inputs = NamedInputs::new()
            .with("a", text_value("first"))
            .with("b", text_value("second"))
            .with("a", text_value("third"));
        assert_eq!(inputs.len(), 3);
        let seen: Vec<&str> = inputs.iter().map(|nv| nv.name.as_str()).collect();
        assert_eq!(seen, vec!["a", "b", "a"]);
    }

    #[test]
    fn named_inputs_get_returns_first_matching_slot() {
        let inputs = NamedInputs::new()
            .with("a", text_value("first"))
            .with("a", text_value("second"));
        let got = inputs.get("a").unwrap();
        match got {
            Value::Text(t) => assert_eq!(t.content, "first"),
            _ => panic!("expected text value"),
        }
    }

    #[test]
    fn named_inputs_get_all_iterates_every_matching_slot() {
        let inputs = NamedInputs::new()
            .with("prompt", text_value("first"))
            .with("prompt", text_value("second"))
            .with("prompt", text_value("third"));
        assert_eq!(inputs.get_all("prompt").count(), 3);
    }

    #[test]
    fn named_inputs_serializes_transparently_as_vec() {
        let inputs = NamedInputs::new()
            .with("prompt", text_value("hi"));
        let json = serde_json::to_string(&inputs).unwrap();
        // `#[serde(transparent)]` — outer wrapper is invisible; the
        // JSON is a bare array of NamedValue.
        assert!(json.starts_with('['));
        let back: NamedInputs = serde_json::from_str(&json).unwrap();
        assert_eq!(back, inputs);
    }

    #[test]
    fn options_builder_composes() {
        let opts = InvocationOptions::default()
            .with_param("temperature", serde_json::json!(0.7))
            .with_param("max-tokens", serde_json::json!(256))
            .with_provider("llama-cpp")
            .with_device("gpu")
            .streaming();
        assert_eq!(opts.provider_hint.as_deref(), Some("llama-cpp"));
        assert_eq!(opts.device_hint.as_deref(), Some("gpu"));
        assert_eq!(opts.stream, Some(true));
        assert_eq!(opts.parameters.len(), 2);
    }

    #[test]
    fn options_streaming_and_buffered_are_mutually_exclusive() {
        let a = InvocationOptions::default().streaming().buffered();
        assert_eq!(a.stream, Some(false));
        let b = InvocationOptions::default().buffered().streaming();
        assert_eq!(b.stream, Some(true));
    }

    #[test]
    fn options_default_serializes_as_empty_object() {
        let opts = InvocationOptions::default();
        let json = serde_json::to_string(&opts).unwrap();
        assert_eq!(json, "{}");
    }
}
