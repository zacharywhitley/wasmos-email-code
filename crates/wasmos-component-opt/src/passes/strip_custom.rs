//! Strip custom sections.
//!
//! Purpose:      §41 — trim custom sections by name pattern.
//! Safety:       SAFE (name/producer sections change external
//!               observability but not behavior).
//! Transformation:
//!               - Remove custom sections matching the configured
//!                 filter. Configurations map to the `--strip-*` CLI
//!                 flags.

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::Component;

/// Which custom sections to strip.
#[derive(Debug, Clone, Copy, Default)]
pub struct StripCustomConfig {
    pub strip_names: bool,
    pub strip_producers: bool,
    pub strip_debug: bool,
    pub strip_all_custom: bool,
}

impl StripCustomConfig {
    fn matches(&self, section_name: &str) -> bool {
        if self.strip_all_custom {
            return true;
        }
        if self.strip_names
            && (section_name == "name"
                || section_name == "component-name"
                || section_name.starts_with("name."))
        {
            return true;
        }
        if self.strip_producers && section_name == "producers" {
            return true;
        }
        if self.strip_debug && section_name.starts_with(".debug") {
            return true;
        }
        false
    }
}

pub struct StripCustom(pub StripCustomConfig);

impl Pass for StripCustom {
    fn name(&self) -> &'static str {
        "strip-custom"
    }
    fn description(&self) -> &'static str {
        "Strip name/producer/debug/all custom sections at component scope (§41)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        let before = c.custom_sections.len();
        let cfg = self.0;
        c.custom_sections.retain(|cs| !cfg.matches(&cs.name));
        let after = c.custom_sections.len();
        if before == after {
            return Ok(PassResult::unchanged());
        }
        let removed = before - after;
        let notes = if ctx.explain {
            vec![format!("stripped {removed} custom section(s)")]
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: removed,
            notes,
        }))
    }
}
