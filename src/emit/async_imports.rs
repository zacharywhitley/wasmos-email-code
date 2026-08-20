//! JSPI async-imports matcher.
//!
//! Encodes the `--async-imports` CLI flag: which wasm imports the
//! emitted JS should wrap in `WebAssembly.Suspending` so that a JS
//! implementation returning a `Promise` suspends the calling wasm
//! frame (per the JS Promise Integration proposal) instead of being
//! silently mis-lowered.
//!
//! The WIT surface is untouched — this is a JS-side transpile
//! decision. It exists because some sync-declared imports are
//! inherently async on some targets (`wasmos:host/http#fetch` in a
//! browser or Workers backend, for instance). Wrapping the JS impl
//! in `WebAssembly.Suspending` is the standard workaround while the
//! WIT itself remains sync.
//!
//! Spec grammar per entry (comma-separated across a single flag,
//! and `--async-imports` may be given multiple times):
//!
//! - `pkg:name/iface[@ver]#fn` — one function on one interface.
//! - `pkg:name/iface[@ver]`    — every function on that interface.
//! - `fn`                       — a world-level (freestanding)
//!                                import by kebab-case name.
//!
//! The interface namespace is compared as a literal string against the
//! `resolve.name_world_key(key)` output (which is what the emitted
//! `_wasmImports[<ns>]` key uses), so the version suffix must match
//! exactly if present.

use std::collections::BTreeSet;

use anyhow::{anyhow, Result};

/// Set of import functions the emitter should wrap in
/// `WebAssembly.Suspending`. Cheap to clone; matcher lookups are
/// `O(log n)` on the two sorted sets.
#[derive(Debug, Default, Clone)]
pub struct AsyncImports {
    /// `(iface_ns, fn_name)` pairs matched exactly.
    exact: BTreeSet<(String, String)>,
    /// Full interface namespaces where every function matches.
    wildcard_iface: BTreeSet<String>,
    /// World-level freestanding function names.
    world_fns: BTreeSet<String>,
    /// Any spec was supplied — the emitted module needs the JSPI
    /// availability guard even if the matcher happens to be empty in
    /// this world's slice.
    any: bool,
}

impl AsyncImports {
    pub fn is_empty(&self) -> bool {
        !self.any
    }

    /// Would emission for `(ns, fn_name)` need the Suspending wrap?
    /// `ns` is the wasm-side namespace as it appears in
    /// `_wasmImports[ns]` — e.g. `"wasmos:host/http@0.1.0"` for an
    /// interface import, or `"$root"` for a world-level freestanding
    /// import.
    pub fn matches(&self, ns: &str, fn_name: &str) -> bool {
        if ns == "$root" {
            return self.world_fns.contains(fn_name);
        }
        if self.wildcard_iface.contains(ns) {
            return true;
        }
        self.exact.contains(&(ns.to_string(), fn_name.to_string()))
    }

    /// Enumerate the matcher's entries in a stable, sorted order for
    /// the `prepare-asyncify` banner comment (PR3.5d Step 4). Shape
    /// mirrors what a downstream caller would pass to
    /// `wasm-opt --pass-arg=asyncify-imports@<list>`:
    ///
    ///   * exact `(iface, fn)`     → `iface.fn`
    ///   * wildcard interface only → `iface.*`
    ///   * world-freestanding fn   → `$root.fn`
    ///
    /// Wildcards remain wildcards because the emit-time matcher does
    /// not have the wasm bytes to enumerate the interface's imports —
    /// that's the job of the `prepare-asyncify` CLI (PR3.5c), which
    /// derives the concrete list from the actual module. This method
    /// is a documentary aid for the banner, not a fully-resolved
    /// allow-list.
    pub fn banner_entries(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(
            self.exact.len() + self.wildcard_iface.len() + self.world_fns.len(),
        );
        for (ns, fname) in &self.exact {
            out.push(format!("{ns}.{fname}"));
        }
        for ns in &self.wildcard_iface {
            out.push(format!("{ns}.*"));
        }
        for fname in &self.world_fns {
            out.push(format!("$root.{fname}"));
        }
        out.sort();
        out
    }

    /// Parse a set of `--async-imports` values into a matcher.
    /// Each string may itself be comma-separated.
    pub fn from_specs<I, S>(specs: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out = Self::default();
        for spec in specs {
            for entry in spec.as_ref().split(',') {
                let e = entry.trim();
                if e.is_empty() {
                    continue;
                }
                out.push(e)?;
            }
        }
        Ok(out)
    }

    fn push(&mut self, entry: &str) -> Result<()> {
        self.any = true;
        // Grammar:
        //   contains ':'    -> interface form
        //     with '#'      -> exact
        //     without '#'   -> wildcard on interface
        //   no ':'          -> world-freestanding function
        if let Some((ns, fname)) = entry.split_once('#') {
            let ns = ns.trim();
            let fname = fname.trim();
            if fname.is_empty() {
                return Err(anyhow!(
                    "async-imports: `{entry}` has a `#` with no function name"
                ));
            }
            if ns.is_empty() {
                // `#fn` — treat as world-level freestanding.
                self.world_fns.insert(fname.to_string());
            } else {
                self.exact.insert((ns.to_string(), fname.to_string()));
            }
        } else if entry.contains(':') {
            self.wildcard_iface.insert(entry.to_string());
        } else {
            self.world_fns.insert(entry.to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_iface_fn() {
        let m = AsyncImports::from_specs(["wasmos:host/http@0.1.0#fetch"]).unwrap();
        assert!(m.matches("wasmos:host/http@0.1.0", "fetch"));
        assert!(!m.matches("wasmos:host/http@0.1.0", "other"));
        assert!(!m.matches("wasmos:host/timers@0.1.0", "fetch"));
    }

    #[test]
    fn parses_iface_wildcard() {
        let m = AsyncImports::from_specs(["wasmos:host/http@0.1.0"]).unwrap();
        assert!(m.matches("wasmos:host/http@0.1.0", "fetch"));
        assert!(m.matches("wasmos:host/http@0.1.0", "anything"));
        assert!(!m.matches("wasmos:host/timers@0.1.0", "fetch"));
    }

    #[test]
    fn parses_world_freestanding() {
        let m = AsyncImports::from_specs(["log", "#other"]).unwrap();
        assert!(m.matches("$root", "log"));
        assert!(m.matches("$root", "other"));
        assert!(!m.matches("$root", "unmatched"));
    }

    #[test]
    fn parses_comma_separated_and_multi_spec() {
        let m = AsyncImports::from_specs([
            "wasmos:host/http@0.1.0#fetch,wasmos:host/timers@0.1.0#sleep",
            "log",
        ])
        .unwrap();
        assert!(m.matches("wasmos:host/http@0.1.0", "fetch"));
        assert!(m.matches("wasmos:host/timers@0.1.0", "sleep"));
        assert!(m.matches("$root", "log"));
        assert!(!m.matches("$root", "fetch"));
    }

    #[test]
    fn rejects_dangling_hash() {
        assert!(AsyncImports::from_specs(["wasmos:host/http#"]).is_err());
    }

    #[test]
    fn empty_is_empty() {
        let m = AsyncImports::default();
        assert!(m.is_empty());
        assert!(!m.matches("wasmos:host/http@0.1.0", "fetch"));
    }

    #[test]
    fn banner_entries_shape() {
        let m = AsyncImports::from_specs([
            "wasmos:host/http@0.1.0#fetch",
            "wasmos:host/timers@0.1.0",
            "async-double",
        ])
        .unwrap();
        let entries = m.banner_entries();
        assert_eq!(
            entries,
            vec![
                "$root.async-double".to_string(),
                "wasmos:host/http@0.1.0.fetch".to_string(),
                "wasmos:host/timers@0.1.0.*".to_string(),
            ]
        );
    }

    #[test]
    fn banner_entries_empty_when_default() {
        assert!(AsyncImports::default().banner_entries().is_empty());
    }
}
