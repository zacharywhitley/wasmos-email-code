/// Wasmtime CLI Emulation
///
/// A WASI CLI application that emulates the native wasmtime CLI
/// using the wasmtime-wit-impl library.

use clap::{Parser, Subcommand};
use anyhow::{Result, Context, bail};
use std::path::PathBuf;
use wasmtime_wit_impl::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Wasmtime: A standalone JIT-style runtime for WebAssembly modules.
#[derive(Parser)]
#[command(name = "wasmtime")]
#[command(version = VERSION)]
#[command(about = "Wasmtime CLI Emulation", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Shorthand for `run` subcommand
    #[arg(value_name = "MODULE")]
    module: Option<PathBuf>,

    /// Arguments to pass to the wasm module
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a WebAssembly module
    Run {
        /// WebAssembly module to run
        #[arg(value_name = "MODULE")]
        module: PathBuf,

        /// Name of function to run (default: _start or main)
        #[arg(long)]
        invoke: Option<String>,

        /// Enable optimization
        #[arg(short = 'O', long)]
        optimize: bool,

        /// Enable SIMD
        #[arg(long)]
        wasm_simd: bool,

        /// Enable multi-value
        #[arg(long)]
        wasm_multi_value: bool,

        /// Enable bulk-memory
        #[arg(long)]
        wasm_bulk_memory: bool,

        /// Enable reference types
        #[arg(long)]
        wasm_reference_types: bool,

        /// Enable threads
        #[arg(long)]
        wasm_threads: bool,

        /// Enable memory64
        #[arg(long)]
        wasm_memory64: bool,

        /// Enable component model
        #[arg(long)]
        wasm_component_model: bool,

        /// Enable fuel with amount
        #[arg(long)]
        fuel: Option<u64>,

        /// Enable epoch interruption
        #[arg(long)]
        epoch_interruption: bool,

        /// Arguments to pass to the module
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Compile a WebAssembly module to native code
    Compile {
        /// WebAssembly module to compile
        #[arg(value_name = "MODULE")]
        module: PathBuf,

        /// Output file (default: MODULE.cwasm)
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// Enable optimization
        #[arg(short = 'O', long)]
        optimize: bool,
    },

    /// Execute a WebAssembly test script
    Wast {
        /// WebAssembly test script
        #[arg(value_name = "SCRIPT")]
        script: PathBuf,
    },

    /// Configuration management
    Config {
        #[command(subcommand)]
        command: ConfigCommands,
    },

    /// Display Cranelift compiler settings
    Settings,

    /// Display version information
    #[command(alias = "-V")]
    Version,
}

#[derive(Subcommand)]
enum ConfigCommands {
    /// Create a new configuration file
    New,

    /// Show current configuration
    Show,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    // Handle direct module execution (shorthand for run)
    if let Some(module_path) = cli.module {
        return run_module(
            module_path,
            None,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
            None,
            false,
            cli.args,
        );
    }

    match cli.command {
        Some(Commands::Run {
            module,
            invoke,
            optimize,
            wasm_simd,
            wasm_multi_value,
            wasm_bulk_memory,
            wasm_reference_types,
            wasm_threads,
            wasm_memory64,
            wasm_component_model,
            fuel,
            epoch_interruption,
            args,
        }) => {
            run_module(
                module,
                invoke,
                optimize,
                wasm_simd,
                wasm_multi_value,
                wasm_bulk_memory,
                wasm_reference_types,
                wasm_threads,
                wasm_memory64,
                wasm_component_model,
                fuel,
                epoch_interruption,
                args,
            )
        }

        Some(Commands::Compile { module, output, optimize }) => {
            compile_module(module, output, optimize)
        }

        Some(Commands::Wast { script }) => {
            execute_wast(script)
        }

        Some(Commands::Config { command }) => {
            match command {
                ConfigCommands::New => create_config(),
                ConfigCommands::Show => show_config(),
            }
        }

        Some(Commands::Settings) => {
            show_settings()
        }

        Some(Commands::Version) => {
            println!("wasmtime-cli {}", VERSION);
            println!("(Emulation using wasmtime-wit-impl)");
            Ok(())
        }

        None => {
            println!("Error: No module specified");
            println!("Usage: wasmtime <MODULE> [ARGS]...");
            println!("       wasmtime run <MODULE> [ARGS]...");
            println!();
            println!("For more information try '--help'");
            std::process::exit(1);
        }
    }
}

fn run_module(
    module_path: PathBuf,
    invoke: Option<String>,
    optimize: bool,
    wasm_simd: bool,
    wasm_multi_value: bool,
    wasm_bulk_memory: bool,
    wasm_reference_types: bool,
    wasm_threads: bool,
    wasm_memory64: bool,
    wasm_component_model: bool,
    fuel: Option<u64>,
    epoch_interruption: bool,
    args: Vec<String>,
) -> Result<()> {
    println!("Running module: {}", module_path.display());

    // Configure engine
    let mut config = EngineConfig::new();

    if optimize {
        config.optimization_level("speed")?;
    }

    config.wasm_simd(wasm_simd);
    config.wasm_multi_value(wasm_multi_value);
    config.wasm_bulk_memory(wasm_bulk_memory);
    config.wasm_reference_types(wasm_reference_types);
    config.wasm_threads(wasm_threads);
    config.wasm_memory64(wasm_memory64);
    config.wasm_component_model(wasm_component_model);
    config.epoch_interruption(epoch_interruption);

    println!("  ✓ Engine configured");

    // Create engine
    let engine = Engine::from_config(config);
    println!("  ✓ Engine created");

    // Create store
    let store = Store::new(&engine);
    println!("  ✓ Store created");

    // Set fuel if specified
    if let Some(fuel_amount) = fuel {
        match store.set_fuel(fuel_amount) {
            Ok(_) => println!("  ✓ Fuel set to {} units", fuel_amount),
            Err(e) => println!("  ⚠ Could not set fuel: {}", e.message),
        }
    }

    // Read module file
    let wasm_bytes = std::fs::read(&module_path)
        .with_context(|| format!("Failed to read module: {}", module_path.display()))?;
    println!("  ✓ Module loaded ({} bytes)", wasm_bytes.len());

    // Compile module
    let module = if module_path.extension().and_then(|s| s.to_str()) == Some("wat") {
        let wat = String::from_utf8(wasm_bytes)
            .context("Module is not valid UTF-8")?;
        Module::from_wat(&engine, &wat)?
    } else {
        Module::new(&engine, &wasm_bytes)?
    };
    println!("  ✓ Module compiled");
    println!("    Imports: {}", module.imports().len());
    println!("    Exports: {}", module.exports().len());

    // Setup WASI if needed
    let has_wasi_imports = module.imports().iter().any(|imp| imp.module == "wasi_snapshot_preview1");

    if has_wasi_imports {
        println!("  ✓ WASI imports detected");
        let mut wasi = WasiCtx::new();
        wasi.inherit_stdio();

        // Pass arguments
        for arg in &args {
            wasi.arg(arg);
        }

        let _wasi_ctx = wasi.build();
        println!("  ✓ WASI context configured");
    }

    // Instantiate module
    let instance = Instance::new(&store, &module, &[])?;
    println!("  ✓ Module instantiated");

    // Determine which function to call
    let func_name = invoke.as_deref().unwrap_or("_start");

    // Call the function
    if let Some(func) = instance.get_func(&store, func_name) {
        println!("\nExecuting function: {}", func_name);
        println!("─".repeat(50));

        match func.call(&store, &[]) {
            Ok(results) => {
                if !results.is_empty() {
                    println!("\nResults:");
                    for (i, result) in results.iter().enumerate() {
                        println!("  [{}] = {:?}", i, result);
                    }
                }

                // Show remaining fuel if it was set
                if fuel.is_some() {
                    if let Ok(remaining) = store.get_fuel() {
                        println!("\nFuel consumed: {} units remaining", remaining);
                    }
                }

                println!("\n✓ Execution completed successfully");
            }
            Err(e) => {
                eprintln!("\n✗ Execution failed: {}", e.message);
                if let Some(trap_code) = e.trap_code {
                    eprintln!("  Trap: {:?}", trap_code);
                }
                std::process::exit(1);
            }
        }
    } else {
        // List available exports
        let exports = instance.exports(&store);
        eprintln!("✗ Function '{}' not found", func_name);
        eprintln!("\nAvailable exports:");
        for export in &exports {
            eprintln!("  - {}", export.name);
        }
        std::process::exit(1);
    }

    Ok(())
}

fn compile_module(module_path: PathBuf, output: Option<PathBuf>, optimize: bool) -> Result<()> {
    println!("Compiling module: {}", module_path.display());

    // Configure engine
    let mut config = EngineConfig::new();
    if optimize {
        config.optimization_level("speed")?;
    }
    let engine = Engine::from_config(config);

    // Read and compile module
    let wasm_bytes = std::fs::read(&module_path)?;
    let module = Module::new(&engine, &wasm_bytes)?;
    println!("  ✓ Module compiled");

    // Serialize to cwasm
    let compiled_bytes = module.serialize()?;

    // Determine output path
    let output_path = output.unwrap_or_else(|| {
        let mut path = module_path.clone();
        path.set_extension("cwasm");
        path
    });

    // Write compiled module
    std::fs::write(&output_path, compiled_bytes)?;
    println!("  ✓ Compiled module saved to: {}", output_path.display());

    Ok(())
}

fn execute_wast(script_path: PathBuf) -> Result<()> {
    println!("Executing WAST script: {}", script_path.display());
    bail!("WAST execution not yet implemented");
}

fn create_config() -> Result<()> {
    let config_content = r#"# Wasmtime Configuration File
#
# This file configures how Wasmtime compiles and executes WebAssembly modules.

[optimization]
# Optimization level: "none", "speed", "speed_and_size"
level = "speed"

# Enable parallel compilation
parallel = true

[wasm]
# WebAssembly proposals
reference-types = true
multi-value = true
bulk-memory = true
simd = true
threads = false
memory64 = false
component-model = false

[limits]
# Maximum memory size (bytes)
max-memory-size = 1073741824  # 1GB

# Maximum WASM stack size (bytes)
max-wasm-stack = 524288  # 512KB

[execution]
# Enable fuel metering
fuel = false

# Enable epoch interruption
epoch-interruption = false
"#;

    let config_path = PathBuf::from("wasmtime.toml");
    std::fs::write(&config_path, config_content)?;

    println!("Created configuration file: {}", config_path.display());
    println!("\nEdit this file to customize Wasmtime behavior.");

    Ok(())
}

fn show_config() -> Result<()> {
    let config_path = PathBuf::from("wasmtime.toml");

    if config_path.exists() {
        let content = std::fs::read_to_string(&config_path)?;
        println!("Current configuration (wasmtime.toml):");
        println!("─".repeat(50));
        println!("{}", content);
    } else {
        println!("No configuration file found.");
        println!("Run 'wasmtime config new' to create one.");
    }

    Ok(())
}

fn show_settings() -> Result<()> {
    println!("Cranelift Compiler Settings");
    println!("─".repeat(50));
    println!();
    println!("Optimization Levels:");
    println!("  • none           - No optimizations");
    println!("  • speed          - Optimize for speed");
    println!("  • speed_and_size - Balance speed and size");
    println!();
    println!("WebAssembly Features:");
    println!("  • reference-types   - Reference types proposal");
    println!("  • multi-value       - Multi-value proposal");
    println!("  • bulk-memory       - Bulk memory operations");
    println!("  • simd              - SIMD proposal");
    println!("  • threads           - Threads proposal");
    println!("  • memory64          - 64-bit memory");
    println!("  • component-model   - Component model");
    println!();
    println!("Execution Control:");
    println!("  • fuel                - Fuel metering");
    println!("  • epoch-interruption  - Epoch-based interruption");
    println!();

    Ok(())
}
