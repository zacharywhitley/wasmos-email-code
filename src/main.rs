use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use wit_js_bindgen::{generate, load_wit, select_world};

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
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let (resolve, worlds) = load_wit(&cli.wit_path)?;
    let world = select_world(&resolve, &worlds, cli.world.as_deref())?;
    let generated = generate(&resolve, world)?;

    fs::create_dir_all(&cli.out)
        .with_context(|| format!("failed to create out dir: {}", cli.out.display()))?;

    let js_path = cli.out.join(format!("{}.mjs", generated.world_name));
    let ts_path = cli.out.join(format!("{}.d.ts", generated.world_name));
    fs::write(&js_path, &generated.js)?;
    fs::write(&ts_path, &generated.ts)?;

    eprintln!("wrote {}", js_path.display());
    eprintln!("wrote {}", ts_path.display());
    Ok(())
}
