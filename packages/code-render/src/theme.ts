// @vela/code-render — theme helpers.
//
// The package pre-loads NOTHING at import time — Shiki instances
// are created lazily on first `highlight()` / `diff({language})`
// call. This module exports a curated default theme list so a caller
// wiring a theme picker into a UI doesn't have to know Shiki's full
// bundled-themes surface (which is ~50 items).
//
// A caller may pass any Shiki bundled theme name to `highlight` /
// `diff`; the exported list is a convenience, not a whitelist.

/**
 * A curated subset of Shiki's bundled themes suitable for a light /
 * dark / high-contrast triad plus a handful of popular alternates.
 * A UI theme picker can render this list without having to enumerate
 * Shiki's full bundle.
 */
export const DEFAULT_THEMES: readonly string[] = Object.freeze([
    "github-dark",
    "github-light",
    "github-dark-dimmed",
    "github-dark-high-contrast",
    "github-light-high-contrast",
    "nord",
    "dracula",
    "monokai",
    "one-dark-pro",
    "one-light",
    "vitesse-dark",
    "vitesse-light",
]);

/**
 * The fallback theme when a caller passes `undefined` or a theme name
 * that Shiki rejects at load time.
 */
export const DEFAULT_THEME = "github-dark";

/**
 * Resolve a caller-supplied theme name to a valid Shiki theme id.
 * Presently a pass-through with fallback — Shiki does its own
 * `bundledThemes` lookup on load. If we grow a real allowlist in
 * future (for offline builds bundling only a subset), the check
 * moves here so callers see a single validation surface.
 */
export function resolveTheme(name: string | undefined): string {
    if (!name || typeof name !== "string" || name.trim().length === 0) {
        return DEFAULT_THEME;
    }
    return name;
}
