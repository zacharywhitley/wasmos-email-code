use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use wit_js_bindgen::{generate_with, load_wit, select_world, Role};

#[derive(Parser)]
#[command(
    name = "wit-js-bindgen",
    about = "Generate JavaScript + TypeScript bindings from a WIT world"
)]
struct Cli {
    wit_path: PathBuf,

    #[arg(short = 'w', long = "world")]
    world: Option<String>,

    #[arg(short = 'o', long = "out")]
    out: PathBuf,

    /// Which side of the wasm/JS boundary to emit for.
    ///   `consumer`    (default) — JS calls a wasm module that exports the WIT.
    ///   `implementer` — JS satisfies a WIT that a wasm module imports.
    /// Comma-separated list emits both in one invocation.
    #[arg(long = "role", default_value = "consumer")]
    role: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let roles: Vec<Role> = cli
        .role
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(Role::parse)
        .collect::<Result<_>>()?;
    if roles.is_empty() {
        anyhow::bail!("--role requires at least one of `consumer`, `implementer`");
    }

    let (resolve, worlds) = load_wit(&cli.wit_path)?;
    let world = select_world(&resolve, &worlds, cli.world.as_deref())?;

    fs::create_dir_all(&cli.out)
        .with_context(|| format!("failed to create out dir: {}", cli.out.display()))?;

    for role in roles {
        let generated = generate_with(&resolve, world, role)?;
        let stem = format!("{}{}", generated.world_name, role.file_stem_suffix());
        let js_path = cli.out.join(format!("{stem}.mjs"));
        let ts_path = cli.out.join(format!("{stem}.d.ts"));
        fs::write(&js_path, &generated.js)?;
        fs::write(&ts_path, &generated.ts)?;
        eprintln!("wrote {}", js_path.display());
        eprintln!("wrote {}", ts_path.display());
    }
    Ok(())
}
