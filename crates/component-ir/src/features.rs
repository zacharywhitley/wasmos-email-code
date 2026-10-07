//! Component Model target-feature flags (design-doc §34).
//!
//! Phase 1 records which type-system constructs appear in a decoded
//! component; the verifier doesn't yet reject anything on this basis
//! (that is a Phase 2+ feature-integrity concern). The bits here are
//! intentionally conservative — grow as new Component Model features
//! enter the IR.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TargetFeatures {
    bits: u32,
}

impl TargetFeatures {
    pub const RESOURCES: u32 = 1 << 0;
    pub const ASYNC: u32 = 1 << 1;
    pub const STREAMS: u32 = 1 << 2;
    pub const FUTURES: u32 = 1 << 3;
    pub const MAP: u32 = 1 << 4;
    pub const START: u32 = 1 << 5;
    pub const NESTED_COMPONENTS: u32 = 1 << 6;
    pub const CUSTOM_SECTIONS: u32 = 1 << 7;
    pub const UTF16: u32 = 1 << 8;
    pub const POST_RETURN: u32 = 1 << 9;
    pub const GC: u32 = 1 << 10;
    pub const FIXED_LENGTH_LIST: u32 = 1 << 11;
    pub const CALLBACK: u32 = 1 << 12;

    pub const fn empty() -> Self {
        Self { bits: 0 }
    }

    pub const fn contains(self, flag: u32) -> bool {
        self.bits & flag == flag
    }

    pub fn set(&mut self, flag: u32) {
        self.bits |= flag;
    }

    pub fn union(mut self, other: Self) -> Self {
        self.bits |= other.bits;
        self
    }

    pub fn bits(self) -> u32 {
        self.bits
    }

    /// Deterministic textual rendering, lowest-set-bit first. Used by
    /// the printer so feature output is stable across runs.
    pub fn render(self) -> String {
        const NAMES: &[(u32, &str)] = &[
            (TargetFeatures::RESOURCES, "resources"),
            (TargetFeatures::ASYNC, "async"),
            (TargetFeatures::STREAMS, "streams"),
            (TargetFeatures::FUTURES, "futures"),
            (TargetFeatures::MAP, "map"),
            (TargetFeatures::START, "start"),
            (TargetFeatures::NESTED_COMPONENTS, "nested-components"),
            (TargetFeatures::CUSTOM_SECTIONS, "custom-sections"),
            (TargetFeatures::UTF16, "utf16"),
            (TargetFeatures::POST_RETURN, "post-return"),
            (TargetFeatures::GC, "gc"),
            (TargetFeatures::FIXED_LENGTH_LIST, "fixed-length-list"),
            (TargetFeatures::CALLBACK, "callback"),
        ];
        let parts: Vec<&str> = NAMES
            .iter()
            .filter(|(bit, _)| self.contains(*bit))
            .map(|(_, name)| *name)
            .collect();
        parts.join(" ")
    }
}
