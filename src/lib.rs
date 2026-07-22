//! WIT → JavaScript / TypeScript bindings generator.
//!
//! Library entry point. The [`generate`] function takes a resolved WIT
//! world and returns the JS and TS source text; the CLI is a thin
//! wrapper around it.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use wit_parser::{Resolve, WorldId};

pub mod emit;
pub mod marshal;
pub mod names;

pub struct Generated {
    pub world_name: String,
    pub js: String,
    pub ts: String,
}

pub fn load_wit(path: &Path) -> Result<(Resolve, Vec<WorldId>)> {
    let mut resolve = Resolve::default();
    let pkg = if path.is_dir() {
        let (pkg, _sources) = resolve.push_dir(path).with_context(|| {
            format!("failed to load WIT package directory: {}", path.display())
        })?;
        pkg
    } else {
        let contents = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read WIT file: {}", path.display()))?;
        resolve
            .push_str(path, &contents)
            .with_context(|| format!("failed to parse WIT file: {}", path.display()))?
    };
    let worlds = resolve.packages[pkg].worlds.values().copied().collect();
    Ok((resolve, worlds))
}

pub fn select_world(
    resolve: &Resolve,
    candidates: &[WorldId],
    name: Option<&str>,
) -> Result<WorldId> {
    match name {
        Some(name) => candidates
            .iter()
            .copied()
            .find(|w| resolve.worlds[*w].name == name)
            .ok_or_else(|| {
                let available: Vec<_> = candidates
                    .iter()
                    .map(|w| resolve.worlds[*w].name.as_str())
                    .collect();
                anyhow!(
                    "world `{name}` not found. available: [{}]",
                    available.join(", ")
                )
            }),
        None => match candidates.len() {
            1 => Ok(candidates[0]),
            0 => Err(anyhow!("no worlds found in WIT package")),
            _ => {
                let available: Vec<_> = candidates
                    .iter()
                    .map(|w| resolve.worlds[*w].name.as_str())
                    .collect();
                Err(anyhow!(
                    "multiple worlds; pass --world <name>. available: [{}]",
                    available.join(", ")
                ))
            }
        },
    }
}

pub fn generate(resolve: &Resolve, world: WorldId) -> Result<Generated> {
    let world_name = resolve.worlds[world].name.clone();
    let js = emit::js::emit(resolve, world)?;
    let ts = emit::ts::emit(resolve, world)?;
    Ok(Generated {
        world_name,
        js,
        ts,
    })
}
