use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;

use wit_js_bindgen::{
    generate_typed_client, generate_with_options, load_wit, select_world, AsyncImports,
    EmitOptions, Role,
};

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
    ///   `consumer`      (default) — JS calls a wasm module that exports the WIT.
    ///   `implementer`   — JS satisfies a WIT that a wasm module imports.
    ///   `runtime-guest` — JS drives a component through the
    ///                     `@tegmentum/wasmos-browser` runtime-guest
    ///                     driver (byte-frame codec; no jco needed).
    /// Comma-separated list emits multiple roles in one invocation.
    #[arg(long = "role", default_value = "consumer")]
    role: String,

    /// Imports whose JS implementations should be wrapped in
    /// `WebAssembly.Suspending` (JSPI). Accepts comma-separated
    /// entries and may be given multiple times. Entry forms:
    ///   `pkg:ns/iface[@ver]#fn` — one function on an interface
    ///   `pkg:ns/iface[@ver]`    — every function on an interface
    ///   `fn`                    — a world-level freestanding import
    ///
    /// The WIT stays sync; this is a JS-side transpile choice for
    /// sync-declared imports whose implementation is inherently async
    /// on some target (e.g. `wasmos:host/http#fetch` in a browser).
    /// The emitted module fails loud at load time if
    /// `WebAssembly.Suspending` isn't available on the host.
    #[arg(long = "async-imports", value_delimiter = ',')]
    async_imports: Vec<String>,

    /// Also emit the D-003 typed-client bindings. Produces one
    /// additional file pair per world:
    ///   `<world>.client.mjs` + `<world>.client.d.ts`
    /// The typed-client bindings marshal through the wasm-cm value-
    /// frame codec (@wasmos/sdk `encodeFrame` / `decodeFrame`), not the
    /// canonical CM ABI, and are consumed by wasmos apps via
    /// `LiveInstance`. See `elena-wasm/docs/generator-design.md`.
    #[arg(long = "typed-client")]
    typed_client: bool,

    /// Emit `_wasmImports` aliases for older wasi `0.2.<N>` versions.
    ///
    /// For every declared `wasi:*@0.2.<D>` interface in the world, the
    /// generated `instantiate()` (or implementer `createImportBag()`)
    /// also assigns `_wasmImports["wasi:<pkg>/<iface>@0.2.<N>"]` for
    /// each `N` in `0..D` to the same stub object as the `0.2.<D>`
    /// entry. Lets a core module produced by
    /// `wasm-tools component unbundle` — which may import the same
    /// wasi interface at multiple `0.2.<N>` tags — link against one
    /// set of stubs. Safe because the wasi 0.2 ABI is stable across
    /// the `0.2.x` track for the interfaces this covers.
    #[arg(long = "auto-alias-wasi")]
    auto_alias_wasi: bool,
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
        anyhow::bail!("--role requires at least one of `consumer`, `implementer`, `runtime-guest`");
    }
    // `--typed-client` targets the D-003 typed-client stack, which sits
    // on top of `LiveInstance` (jco-shaped). It is not meaningful in the
    // runtime-guest lane — the runtime-guest emitter already produces a
    // typed factory (`bindRuntimeGuest`) that speaks the byte-frame
    // codec directly, without a `LiveInstance` layer. Rejecting the
    // combination up front keeps two subtly different typed surfaces
    // from being emitted side-by-side into the same out dir.
    if cli.typed_client && roles.iter().any(|r| matches!(r, Role::RuntimeGuest)) {
        anyhow::bail!(
            "--typed-client is incompatible with --role runtime-guest \
             (the runtime-guest emitter already produces the typed factory `bindRuntimeGuest`)"
        );
    }

    let async_imports = AsyncImports::from_specs(cli.async_imports.iter())
        .context("failed to parse --async-imports")?;
    let options = EmitOptions {
        async_imports,
        auto_alias_wasi: cli.auto_alias_wasi,
    };

    let (resolve, worlds) = load_wit(&cli.wit_path)?;
    let world = select_world(&resolve, &worlds, cli.world.as_deref())?;

    fs::create_dir_all(&cli.out)
        .with_context(|| format!("failed to create out dir: {}", cli.out.display()))?;

    for role in roles {
        let generated = generate_with_options(&resolve, world, role, options.clone())?;
        let stem = format!("{}{}", generated.world_name, role.file_stem_suffix());
        let js_path = cli.out.join(format!("{stem}.mjs"));
        let ts_path = cli.out.join(format!("{stem}.d.ts"));
        fs::write(&js_path, &generated.js)?;
        fs::write(&ts_path, &generated.ts)?;
        eprintln!("wrote {}", js_path.display());
        eprintln!("wrote {}", ts_path.display());
    }

    if cli.typed_client {
        let generated = generate_typed_client(&resolve, world)?;
        let stem = format!("{}.client", generated.world_name);
        let js_path = cli.out.join(format!("{stem}.mjs"));
        let ts_path = cli.out.join(format!("{stem}.d.ts"));
        fs::write(&js_path, &generated.js)?;
        fs::write(&ts_path, &generated.ts)?;
        eprintln!("wrote {}", js_path.display());
        eprintln!("wrote {}", ts_path.display());
    }

    Ok(())
}
