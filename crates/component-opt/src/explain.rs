//! Pass remarks — the data the `--explain` CLI flag renders.
//!
//! Every pass emits remarks for the transformations it applied (or
//! declined to apply). The pipeline collates them into a `RemarkLog`
//! that preserves insertion order (determinism anchor).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remark {
    pub pass: &'static str,
    pub category: RemarkCategory,
    pub subject: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemarkCategory {
    Applied,
    Rejected,
    Info,
}

impl RemarkCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            RemarkCategory::Applied => "applied",
            RemarkCategory::Rejected => "rejected",
            RemarkCategory::Info => "info",
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct RemarkLog {
    entries: Vec<Remark>,
}

impl RemarkLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, remark: Remark) {
        self.entries.push(remark);
    }

    pub fn iter(&self) -> impl Iterator<Item = &Remark> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Deterministic text rendering, one line per remark.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for r in &self.entries {
            out.push_str(r.pass);
            out.push_str(": ");
            out.push_str(r.category.as_str());
            out.push(' ');
            out.push_str(&r.subject);
            if !r.detail.is_empty() {
                out.push_str(" — ");
                out.push_str(&r.detail);
            }
            out.push('\n');
        }
        out
    }
}
