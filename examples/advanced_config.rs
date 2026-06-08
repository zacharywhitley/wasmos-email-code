/// Advanced engine configuration example
///
/// Demonstrates various configuration options available in Wasmtime

use wasmtime_wit_impl::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Advanced Configuration Example ===\n");

    // Create a highly configured engine
    let mut config = EngineConfig::new();

    // Enable WebAssembly proposals
    println!("1. Enabling WebAssembly proposals...");
    config.wasm_reference_types(true);
    config.wasm_multi_value(true);
    config.wasm_bulk_memory(true);
    config.wasm_simd(true);
    config.wasm_threads(false); // Disable threads for this example
    config.wasm_multi_memory(true);
    config.wasm_memory64(false);
    println!("   ✓ Proposals configured");

    // Set optimization level
    println!("\n2. Configuring optimization...");
    config.optimization_level("speed_and_size")?;
    config.parallel_compilation(true);
    println!("   ✓ Optimization configured");

    // Configure debugging
    println!("\n3. Configuring debug info...");
    config.debug_info(true);
    println!("   ✓ Debug info enabled");

    // Configure memory
    println!("\n4. Configuring memory limits...");
    config.static_memory_maximum_size(1024 * 1024 * 1024); // 1GB
    config.static_memory_guard_size(64 * 1024); // 64KB
    config.dynamic_memory_guard_size(64 * 1024);
    println!("   ✓ Memory limits configured");

    // Configure execution control
    println!("\n5. Configuring execution control...");
    config.max_wasm_stack(512 * 1024); // 512KB stack
    config.epoch_interruption(true);
    println!("   ✓ Execution control configured");

    // Create engine with configuration
    println!("\n6. Creating configured engine...");
    let engine = Engine::from_config(config);
    println!("   ✓ Engine created with advanced configuration");

    // Create a store with fuel metering
    println!("\n7. Creating store with fuel metering...");
    let store = Store::new(&engine);

    // Enable fuel (if supported by config)
    match store.set_fuel(1_000_000) {
        Ok(_) => println!("   ✓ Fuel metering enabled (1,000,000 units)"),
        Err(_) => println!("   ⚠ Fuel metering not available (needs async support)"),
    }

    println!("\n=== Advanced configuration complete! ===");
    println!("\nConfiguration summary:");
    println!("  • WebAssembly proposals: reference-types, multi-value, bulk-memory, SIMD");
    println!("  • Optimization: speed_and_size with parallel compilation");
    println!("  • Debug info: enabled");
    println!("  • Memory limits: 1GB max, 64KB guards");
    println!("  • Stack size: 512KB");
    println!("  • Epoch interruption: enabled");

    Ok(())
}
