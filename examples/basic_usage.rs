/// Basic usage example of the Wasmtime WIT implementation
///
/// This example demonstrates how to:
/// 1. Create and configure a Wasmtime engine
/// 2. Compile a WebAssembly module
/// 3. Create a store
/// 4. Instantiate the module
/// 5. Call exported functions

use wasmtime_wit_impl::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Wasmtime WIT Implementation Example ===\n");

    // Step 1: Create engine configuration
    println!("1. Creating engine configuration...");
    let mut config = EngineConfig::new();
    config.wasm_simd(true);
    config.wasm_multi_value(true);
    config.optimization_level("speed")?;
    println!("   ✓ Engine configured with SIMD and optimization");

    // Step 2: Create engine
    println!("\n2. Creating Wasmtime engine...");
    let engine = Engine::from_config(config);
    println!("   ✓ Engine created");

    // Step 3: Compile a simple WebAssembly module
    println!("\n3. Compiling WebAssembly module...");
    let wat = r#"
        (module
            (func (export "add") (param i32 i32) (result i32)
                local.get 0
                local.get 1
                i32.add
            )
            (func (export "multiply") (param i32 i32) (result i32)
                local.get 0
                local.get 1
                i32.mul
            )
            (memory (export "memory") 1)
        )
    "#;

    let module = Module::from_wat(&engine, wat)?;
    println!("   ✓ Module compiled successfully");
    println!("   Imports: {}", module.imports().len());
    println!("   Exports: {}", module.exports().len());

    // Step 4: Create a store
    println!("\n4. Creating execution store...");
    let store = Store::new(&engine);
    println!("   ✓ Store created");

    // Step 5: Instantiate the module
    println!("\n5. Instantiating module...");
    let instance = Instance::new(&store, &module, &[])?;
    println!("   ✓ Module instantiated");

    // Step 6: Get and call exported functions
    println!("\n6. Calling exported functions...");

    if let Some(add_func) = instance.get_func(&store, "add") {
        let args = vec![Val::I32(10), Val::I32(32)];
        let results = add_func.call(&store, &args)?;

        if let Val::I32(result) = results[0] {
            println!("   add(10, 32) = {}", result);
        }
    }

    if let Some(mul_func) = instance.get_func(&store, "multiply") {
        let args = vec![Val::I32(6), Val::I32(7)];
        let results = mul_func.call(&store, &args)?;

        if let Val::I32(result) = results[0] {
            println!("   multiply(6, 7) = {}", result);
        }
    }

    // Step 7: Access memory
    println!("\n7. Accessing exported memory...");
    if let Some(memory) = instance.get_memory(&store, "memory") {
        let size = memory.size(&store);
        let data_size = memory.data_size(&store);
        println!("   Memory size: {} pages ({} bytes)", size, data_size);

        // Write some data
        let data = vec![1, 2, 3, 4, 5];
        memory.write(&store, 0, &data)?;
        println!("   ✓ Wrote {} bytes to memory", data.len());

        // Read it back
        let read_data = memory.read(&store, 0, 5)?;
        println!("   ✓ Read back: {:?}", read_data);
    }

    println!("\n=== Example completed successfully! ===");
    Ok(())
}
