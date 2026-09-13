//! Corpus survey: for every `*.wasm` file in a directory, count
//! how many embedded core modules would be skipped by the
//! `binaryen-component` backend's analyzer-gated skip. Answers
//! "how much of the corpus needs Binaryen at all?"
//!
//! Doesn't actually run Binaryen — inspects each embedded module
//! directly via `wasmparser` for `num_functions == 0 &&
//! !has_memory`, which is exactly the predicate the
//! `BinaryenComponentOptimizer` uses to trigger its skip.
//!
//! ```
//! cargo run --release --example binaryen_necessity -- <dir>
//! ```
//!
//! Output columns: artifact name, module count, would-be-skipped
//! count, "would-need-binaryen" count. Trailing aggregate line
//! sums across the corpus.

use anyhow::{Context, Result};
use std::path::PathBuf;
use wasmos_component_opt::parse;

fn count_type_ref(ty: &wasmparser::TypeRef, funcs: &mut u32, has_mem: &mut bool) {
    if matches!(ty, wasmparser::TypeRef::Func(_)) {
        *funcs += 1;
    }
    if matches!(ty, wasmparser::TypeRef::Memory(_)) {
        *has_mem = true;
    }
}

fn is_trivial_module(bytes: &[u8]) -> bool {
    let mut num_functions = 0u32;
    let mut has_memory = false;
    // A quick single-pass scan — we only need the two counters
    // the analyzer would compute. Any parse error means "not
    // trivial" (Binaryen would surface the same error).
    if let Ok(payloads) = wasmparser::Parser::new(0).parse_all(bytes).collect::<Result<Vec<_>, _>>() {
        for p in payloads {
            match p {
                wasmparser::Payload::FunctionSection(reader) => {
                    // FunctionSection lists FUNCTIONS defined in
                    // this module (excluding imports). num_functions
                    // in Binaryen's analyzer sums locally-defined
                    // + imported funcs; matching that here means
                    // also counting function imports.
                    num_functions += reader.count();
                }
                wasmparser::Payload::ImportSection(reader) => {
                    for group in reader {
                        let Ok(group) = group else { continue };
                        // `Imports` is a group enum. Each variant
                        // maps to one or more `TypeRef`s.
                        match group {
                            wasmparser::Imports::Single(_, imp) => {
                                count_type_ref(&imp.ty, &mut num_functions, &mut has_memory);
                            }
                            wasmparser::Imports::Compact1 { items, .. } => {
                                for it in items {
                                    if let Ok(it) = it {
                                        count_type_ref(
                                            &it.ty,
                                            &mut num_functions,
                                            &mut has_memory,
                                        );
                                    }
                                }
                            }
                            wasmparser::Imports::Compact2 { ty, names, .. } => {
                                let n = names.count();
                                match ty {
                                    wasmparser::TypeRef::Func(_) => num_functions += n,
                                    wasmparser::TypeRef::Memory(_) => has_memory = true,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                wasmparser::Payload::MemorySection(reader) => {
                    if reader.count() > 0 {
                        has_memory = true;
                    }
                }
                _ => {}
            }
        }
    }
    num_functions == 0 && !has_memory
}

fn survey_component(bytes: &[u8]) -> Result<(usize, usize)> {
    let comp = parse(bytes)?;
    let mut total = 0usize;
    let mut skippable = 0usize;
    for (_id, m) in comp.core_modules.iter() {
        total += 1;
        if is_trivial_module(&m.bytes) {
            skippable += 1;
        }
    }
    // Recurse into nested components.
    for (_id, n) in comp.nested_components.iter() {
        if let Ok((t, s)) = survey_component(&n.bytes) {
            total += t;
            skippable += s;
        }
    }
    Ok((total, skippable))
}

fn main() -> Result<()> {
    let dir: PathBuf = std::env::args()
        .nth(1)
        .context("usage: binaryen_necessity <dir>")?
        .into();
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
        .with_context(|| format!("readdir {}", dir.display()))?
        .filter_map(|r| r.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wasm"))
        .collect();
    entries.sort();
    println!(
        "{:<55}  {:>7}  {:>10}  {:>10}",
        "artifact", "modules", "skippable", "needs-binaryen"
    );
    let mut agg_total = 0usize;
    let mut agg_skip = 0usize;
    for path in &entries {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("?");
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let (total, skippable) = match survey_component(&bytes) {
            Ok(x) => x,
            Err(_) => (0, 0),
        };
        println!(
            "{:<55}  {:>7}  {:>10}  {:>10}",
            trunc(name, 55),
            total,
            skippable,
            total.saturating_sub(skippable),
        );
        agg_total += total;
        agg_skip += skippable;
    }
    let pct = if agg_total > 0 {
        100.0 * (agg_skip as f64) / (agg_total as f64)
    } else {
        0.0
    };
    println!(
        "total: {} core modules, {} skippable ({:.1}%), {} would need binaryen",
        agg_total,
        agg_skip,
        pct,
        agg_total.saturating_sub(agg_skip)
    );
    Ok(())
}

fn trunc(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}…", &s[..n.saturating_sub(1)])
    }
}
