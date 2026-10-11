//! [`ConformanceCase`] and [`Suite`] — the shape a conformance
//! suite carries.

/// One conformance test case.
///
/// Generic over `Input` (what the runner consumes) and `Output`
/// (what the runner produces + the oracle compares against
/// `expected`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ConformanceCase<Input, Output> {
    /// Human-readable case name — surfaced in the report.
    pub name: String,
    /// Free-form description; may be empty.
    pub description: String,
    /// The input the runner consumes.
    pub input: Input,
    /// The output the oracle compares against.
    pub expected: Output,
    /// Per-case override on the suite's tolerance.  `None` =
    /// "use the oracle's default"; `Some(x)` = "compare with
    /// this tolerance regardless of suite-level default."
    /// Meaningful only when the oracle honors per-case
    /// tolerance ([`FloatTolerance`] does; [`ExactMatch`]
    /// ignores it).
    ///
    /// [`FloatTolerance`]: crate::oracle::FloatTolerance
    /// [`ExactMatch`]: crate::oracle::ExactMatch
    pub tolerance: Option<f32>,
}

/// A conformance suite — every case for one interface, plus
/// suite-level metadata.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Suite<Input, Output> {
    /// The interface the suite covers (e.g.
    /// `tegmentum:cognition-vision@1.0.0/detect`).
    pub interface: String,
    /// Suite version — bumps when cases are added or removed.
    pub version: String,
    /// The cases themselves.
    pub cases: Vec<ConformanceCase<Input, Output>>,
}

impl<Input, Output> Suite<Input, Output> {
    /// A fresh suite with no cases.
    pub fn new(interface: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            interface: interface.into(),
            version: version.into(),
            cases: Vec::new(),
        }
    }

    /// Push one case; return `self` for chaining.
    pub fn with_case(mut self, case: ConformanceCase<Input, Output>) -> Self {
        self.cases.push(case);
        self
    }

    /// How many cases in the suite.
    pub fn len(&self) -> usize {
        self.cases.len()
    }

    /// Is the suite empty?
    pub fn is_empty(&self) -> bool {
        self.cases.is_empty()
    }
}

impl<Input, Output> ConformanceCase<Input, Output> {
    /// Convenience constructor.
    pub fn new(
        name: impl Into<String>,
        input: Input,
        expected: Output,
    ) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            input,
            expected,
            tolerance: None,
        }
    }

    /// Attach a description; returns `self` for chaining.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Attach a per-case tolerance; returns `self` for
    /// chaining.
    pub fn with_tolerance(mut self, tolerance: f32) -> Self {
        self.tolerance = Some(tolerance);
        self
    }
}
