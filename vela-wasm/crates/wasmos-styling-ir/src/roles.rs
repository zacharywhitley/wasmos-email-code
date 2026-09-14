// Role catalog — loaded from a static seed that mirrors
// `docs/styling-ir/roles.md`.
//
// The docs-side catalog is the source of truth for humans; this Rust
// mirror is the source of truth for the compiler. Both files must
// stay in sync; the seed here captures the same 44 roles across 9
// categories the docs-side file describes.

use std::collections::HashMap;

/// Role family determines the contrast-validation threshold selection
/// per paper-compile Gap 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoleFamily {
    Surface,
    Text,
    Action,
    Status,
    Border,
    Focus,
    Selection,
    Scrim,
    Chip,
    /// Chart palette roles: categorical / sequential / diverging
    /// data-mark palettes plus axis-line / grid scaffolding roles.
    /// Landed 2026-08-08 per D-018's chart-palette follow-up. Data
    /// marks aren't text, so the family reads the non-text contrast
    /// threshold; the palette roles themselves (categorical, sequential,
    /// diverging) have no contrast target — they're data encodings, not
    /// UI affordances — and their compile-time contrast check is a no-op.
    ChartPalette,
}

impl RoleFamily {
    pub fn from_id(id: &str) -> Option<Self> {
        let (fam, _) = id.split_once('.')?;
        Some(match fam {
            "surface" => Self::Surface,
            "text" => Self::Text,
            "action" => Self::Action,
            "status" => Self::Status,
            "border" => Self::Border,
            "focus" => Self::Focus,
            "selection" => Self::Selection,
            "scrim" => Self::Scrim,
            "chip" => Self::Chip,
            "chart" => Self::ChartPalette,
            _ => return None,
        })
    }

    /// Is this role expected to sit as-text on a surface? Text roles
    /// use the WCAG text-contrast thresholds (AA = 4.5:1 for normal
    /// text); non-text roles use the non-text threshold (3:1).
    /// See paper-compile Gap 7.
    pub fn is_text_role(self) -> bool {
        matches!(self, Self::Text)
    }
}

/// A single role in the catalog.
#[derive(Debug, Clone)]
pub struct Role {
    pub id: String,
    pub family: RoleFamily,
    pub intent: &'static str,
    /// Reference value under the light theme (colour hex or CSS
    /// keyword like `transparent`). Non-colour roles carry the
    /// starting-point value in a form the catalog naturally supports.
    pub reference_light_value: &'static str,
    /// The role this role contrasts against, if any.
    pub contrast_target_role: Option<&'static str>,
}

/// The seed role catalog.
#[derive(Debug, Clone)]
pub struct RoleCatalog {
    roles: HashMap<String, Role>,
}

impl Default for RoleCatalog {
    fn default() -> Self {
        Self::seed()
    }
}

impl RoleCatalog {
    /// Build the catalog from the seed described in
    /// `docs/styling-ir/roles.md`.
    pub fn seed() -> Self {
        let entries: Vec<(&str, RoleFamily, &str, &str, Option<&str>)> = vec![
            // Surface
            ("surface.application", RoleFamily::Surface, "page-level substrate", "#ffffff", Some("text.primary")),
            ("surface.panel", RoleFamily::Surface, "bounded container", "#f9fafb", Some("text.primary")),
            ("surface.panel-alt", RoleFamily::Surface, "second panel tone", "#f3f4f6", Some("text.primary")),
            ("surface.overlay", RoleFamily::Surface, "floated surface", "#ffffff", Some("text.primary")),
            ("surface.raised", RoleFamily::Surface, "visually lifted surface", "#ffffff", Some("text.primary")),
            ("surface.sunken", RoleFamily::Surface, "visually recessed surface", "#f3f4f6", Some("text.primary")),
            ("surface.inverse", RoleFamily::Surface, "dark-on-light emphasis surface", "#111827", Some("text.inverse")),
            // Text
            ("text.primary", RoleFamily::Text, "body copy and headings", "#111827", Some("surface.application")),
            ("text.secondary", RoleFamily::Text, "supporting text", "#4b5563", Some("surface.application")),
            ("text.tertiary", RoleFamily::Text, "ancillary text", "#6b7280", Some("surface.application")),
            ("text.disabled", RoleFamily::Text, "text on inactive control", "#9ca3af", Some("surface.application")),
            ("text.inverse", RoleFamily::Text, "text on dark surface", "#f9fafb", Some("surface.inverse")),
            ("text.on-accent", RoleFamily::Text, "text on accent surface", "#ffffff", Some("action.primary")),
            ("text.on-destructive", RoleFamily::Text, "text on destructive surface", "#ffffff", Some("action.destructive")),
            ("text.help", RoleFamily::Text, "informational form-control help text", "#6b7280", Some("surface.application")),
            ("text.error", RoleFamily::Text, "validation-failure form-control text", "#dc2626", Some("surface.application")),
            // Actions
            ("action.primary", RoleFamily::Action, "single most important call to action", "#2563eb", Some("text.on-accent")),
            ("action.secondary", RoleFamily::Action, "secondary call to action", "#e5e7eb", Some("text.primary")),
            ("action.quiet", RoleFamily::Action, "low-weight repeated-use action", "transparent", Some("text.primary")),
            ("action.destructive", RoleFamily::Action, "dangerous action", "#dc2626", Some("text.on-destructive")),
            ("action.link", RoleFamily::Action, "inline anchor styling", "#2563eb", Some("surface.application")),
            ("action.toggle", RoleFamily::Action, "stateful toggle control", "#2563eb", Some("text.on-accent")),
            // Status
            ("status.info", RoleFamily::Status, "informational state", "#2563eb", Some("surface.application")),
            ("status.success", RoleFamily::Status, "operation succeeded", "#16a34a", Some("surface.application")),
            ("status.warning", RoleFamily::Status, "attention required", "#d97706", Some("surface.application")),
            ("status.error", RoleFamily::Status, "operation failed", "#dc2626", Some("surface.application")),
            ("status.neutral", RoleFamily::Status, "no-signal state", "#6b7280", Some("surface.application")),
            // Borders
            ("border.subtle", RoleFamily::Border, "barely-visible separator", "#f3f4f6", Some("surface.application")),
            ("border.default", RoleFamily::Border, "standard container edge", "#e5e7eb", Some("surface.application")),
            ("border.strong", RoleFamily::Border, "emphasized input edge", "#9ca3af", Some("surface.application")),
            ("border.focus", RoleFamily::Border, "inset focus ring edge", "#2563eb", Some("surface.application")),
            ("border.error", RoleFamily::Border, "invalid input edge", "#dc2626", Some("surface.application")),
            // Focus
            ("focus.default", RoleFamily::Focus, "standard focus ring", "#2563eb", Some("surface.application")),
            ("focus.strong", RoleFamily::Focus, "high-contrast focus ring", "#1e3a8a", Some("surface.application")),
            ("focus.inset", RoleFamily::Focus, "inset focus ring", "#2563eb", Some("surface.application")),
            // Selection
            ("selection.background", RoleFamily::Selection, "selection surface", "#dbeafe", Some("selection.text")),
            ("selection.text", RoleFamily::Selection, "selection text", "#111827", Some("selection.background")),
            ("selection.text-secondary", RoleFamily::Selection, "supporting selection text", "#4b5563", Some("selection.background")),
            // Scrim
            ("scrim.overlay", RoleFamily::Scrim, "overlay dim layer", "rgba(17, 24, 39, 0.32)", Some("surface.overlay")),
            ("scrim.modal", RoleFamily::Scrim, "modal dim layer", "rgba(17, 24, 39, 0.56)", Some("surface.overlay")),
            ("scrim.tooltip", RoleFamily::Scrim, "tooltip dim layer", "rgba(17, 24, 39, 0.16)", Some("surface.inverse")),
            // Chip
            ("chip.background", RoleFamily::Chip, "tag / badge / filter-chip surface", "#e5e7eb", Some("chip.text")),
            ("chip.text", RoleFamily::Chip, "label text on a chip surface", "#111827", Some("chip.background")),
            ("chip.border", RoleFamily::Chip, "chip edge against host surface", "#d1d5db", Some("chip.background")),
            // Chart palette — landed 2026-08-08 per D-018 §Consequences
            // and docs/styling-ir/roles.md §"Chart palette". Palette
            // roles (categorical, sequential, diverging) name no
            // contrast target — data marks aren't held to WCAG. Axis
            // and grid ARE ui-affordances and target
            // surface.application at non-text contrast (compiler
            // handles this through the family's is_text_role() = false
            // branch); the high-contrast theme is separately validated
            // at AAA 4.5:1 large-graphical in contrast.rs.
            ("chart.categorical", RoleFamily::ChartPalette, "categorical series palette (>=8 hues, cycled)", "palette", None),
            ("chart.sequential", RoleFamily::ChartPalette, "sequential two-anchor ramp", "anchors", None),
            ("chart.diverging", RoleFamily::ChartPalette, "diverging warm/neutral/cool ramp", "anchors", None),
            ("chart.axis-line", RoleFamily::ChartPalette, "axis stroke + tick colour", "#9ca3af", Some("surface.application")),
            ("chart.grid", RoleFamily::ChartPalette, "plot-area gridlines", "#e5e7eb", Some("surface.application")),
        ];
        let mut roles = HashMap::with_capacity(entries.len());
        for (id, family, intent, ref_v, target) in entries {
            roles.insert(
                id.to_string(),
                Role {
                    id: id.to_string(),
                    family,
                    intent,
                    reference_light_value: ref_v,
                    contrast_target_role: target,
                },
            );
        }
        Self { roles }
    }

    pub fn get(&self, id: &str) -> Option<&Role> {
        self.roles.get(id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.roles.contains_key(id)
    }

    pub fn len(&self) -> usize {
        self.roles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.roles.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Role> {
        self.roles.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_catalog_has_forty_nine_roles() {
        // Matches roles.md's "Seed count: 49 roles across 10
        // categories" post-2026-08-08 (chart-palette landing).
        assert_eq!(RoleCatalog::seed().len(), 49);
    }

    #[test]
    fn seed_catalog_contains_chart_palette_roles() {
        // Third-batch additions (docs-PR against the seed catalog,
        // 2026-08-08): chart.categorical / .sequential / .diverging /
        // .axis-line / .grid land per D-018's chart-palette follow-up.
        let cat = RoleCatalog::seed();
        for id in [
            "chart.categorical",
            "chart.sequential",
            "chart.diverging",
            "chart.axis-line",
            "chart.grid",
        ] {
            assert!(cat.contains(id), "missing seed role {id}");
        }
        assert_eq!(
            RoleFamily::from_id("chart.categorical"),
            Some(RoleFamily::ChartPalette)
        );
        // Palette roles carry no contrast target — data marks aren't
        // held to WCAG. Axis + grid DO name a contrast target.
        assert_eq!(cat.get("chart.categorical").unwrap().contrast_target_role, None);
        assert_eq!(cat.get("chart.sequential").unwrap().contrast_target_role, None);
        assert_eq!(cat.get("chart.diverging").unwrap().contrast_target_role, None);
        assert_eq!(
            cat.get("chart.axis-line").unwrap().contrast_target_role,
            Some("surface.application")
        );
        assert_eq!(
            cat.get("chart.grid").unwrap().contrast_target_role,
            Some("surface.application")
        );
    }

    #[test]
    fn seed_catalog_contains_chip_and_help_error_roles() {
        // Second-batch additions (docs-PR against the seed catalog):
        // chip triple + text.help/error land alongside the initial 39.
        let cat = RoleCatalog::seed();
        for id in [
            "chip.background",
            "chip.text",
            "chip.border",
            "text.help",
            "text.error",
        ] {
            assert!(cat.contains(id), "missing seed role {id}");
        }
        assert_eq!(
            RoleFamily::from_id("chip.background"),
            Some(RoleFamily::Chip)
        );
    }

    #[test]
    fn seed_catalog_contains_paper_compile_roles() {
        let cat = RoleCatalog::seed();
        for id in [
            "action.primary",
            "action.secondary",
            "action.destructive",
            "text.on-accent",
            "text.on-destructive",
            "text.primary",
            "surface.application",
            "focus.default",
            "focus.strong",
            "border.focus",
        ] {
            assert!(cat.contains(id), "missing seed role {id}");
        }
    }

    #[test]
    fn role_family_from_id() {
        assert_eq!(
            RoleFamily::from_id("action.primary"),
            Some(RoleFamily::Action)
        );
        assert_eq!(RoleFamily::from_id("text.primary"), Some(RoleFamily::Text));
        assert_eq!(RoleFamily::from_id("nope"), None);
    }
}
