# Wasmtime WIT Implementation

This document describes the Rust implementation of the Wasmtime WIT interfaces.

## Architecture

The implementation is organized into modules that correspond to the WIT interface files:

```
src/
├── lib.rs          - Main library entry point
├── types.rs        - Core type conversions (types.wit)
├── config.rs       - Engine configuration (config.wit)
├── engine.rs       - Engine management (engine.wit)
├── store.rs        - Store operations (store.wit)
├── module.rs       - Module compilation (module.wit)
├── instance.rs     - Instance and runtime objects (instance.wit)
├── linker.rs       - Import linking (linker.wit)
├── component.rs    - Component Model (component.wit) - stub
├── wasi.rs         - WASI integration (wasi.wit)
└── [advanced]/     - Advanced features (profiling, debug, async, etc.) - stubs
```

## Implementation Status

### ✅ Fully Implemented

- **types.rs** - Type conversions between WIT and Wasmtime types
  - `ValType` - WebAssembly value types
  - `Val` - Runtime values
  - `TrapCode` - Trap classification
  - `Error` - Error handling with trap information

- **config.rs** - Engine configuration
  - All WebAssembly proposal flags
  - Optimization levels
  - Cranelift compiler settings
  - Memory configuration
  - Pooling allocator setup

- **engine.rs** - Engine management
  - Engine creation with default/custom config
  - Epoch incrementation

- **store.rs** - Store operations
  - Store creation and management
  - Fuel metering (set, get, consume, add)
  - Epoch deadline management
  - Resource limits

- **module.rs** - Module compilation
  - Compile from binary or WAT
  - Module validation
  - Serialization/deserialization
  - Import/export introspection
  - Type information

- **instance.rs** - Runtime objects
  - Instance creation and instantiation
  - Function calls with typed arguments
  - Memory operations (read, write, grow)
  - Table operations (get, set, grow)
  - Global operations (get, set)

- **linker.rs** - Import linking
  - Define imports (functions, memories, tables, globals)
  - Module instantiation via linker
  - Aliasing
  - Host function wrapping

- **wasi.rs** - WASI integration
  - WASI context building
  - stdio configuration
  - Arguments and environment variables
  - Preopened directories

### 🚧 Stub Implementations

The following modules have placeholder implementations and would need full development:

- **component.rs** - Component Model support
- **profiling.rs** - Profiling and performance monitoring
- **debug.rs** - Debugging support
- **async_impl.rs** - Async execution
- **cache.rs** - Compilation caching
- **compiler.rs** - Advanced compiler configuration
- **trap.rs** - Trap handling
- **limiter.rs** - Resource limiting
- **gc.rs** - Garbage collection
- **logging.rs** - Logging and tracing
- **threads.rs** - Threading support

## Key Design Decisions

### Resource Management

The implementation uses `Arc` and `Mutex` for sharing Wasmtime objects safely:

```rust
pub struct Store {
    inner: Arc<Mutex<wasmtime::Store<()>>>,
}
```

This allows resources to be shared across the WIT interface boundary while maintaining Rust's safety guarantees.

### Error Handling

All Wasmtime errors are converted to the WIT `Error` type:

```rust
impl From<anyhow::Error> for Error {
    fn from(err: anyhow::Error) -> Self {
        Error {
            message: err.to_string(),
            trap_code: err.downcast_ref::<wasmtime::Trap>()
                .map(|t| TrapCode::from(t.clone())),
        }
    }
}
```

### Value Conversion

WebAssembly values are converted between WIT and Wasmtime representations:

```rust
impl Val {
    pub fn to_wasmtime(&self, store: &mut wasmtime::Store<()>) -> wasmtime::Val {
        match self {
            Val::I32(v) => wasmtime::Val::I32(*v),
            Val::I64(v) => wasmtime::Val::I64(*v),
            // ...
        }
    }
}
```

## Usage Examples

### Basic Module Compilation and Execution

```rust
use wasmtime_wit_impl::*;

// Configure engine
let mut config = EngineConfig::new();
config.optimization_level("speed")?;

// Create engine and store
let engine = Engine::from_config(config);
let store = Store::new(&engine);

// Compile module
let module = Module::from_wat(&engine, "(module ...)")?;

// Instantiate
let instance = Instance::new(&store, &module, &[])?;

// Call function
let func = instance.get_func(&store, "add").unwrap();
let results = func.call(&store, &[Val::I32(1), Val::I32(2)])?;
```

### WASI Integration

```rust
let mut wasi = WasiCtx::new();
wasi.inherit_stdio();
wasi.arg("program");
wasi.env("KEY", "value");
wasi.preopened_dir("/host/path", "/guest")?;
let ctx = wasi.build();
```

## Building and Testing

```bash
# Build the library
cargo build

# Run tests
cargo test

# Run examples
cargo run --example basic_usage
cargo run --example wasi_example
cargo run --example advanced_config

# Build release version
cargo build --release
```

## Future Work

### Priority 1: Complete Core Features

1. **Component Model** - Full implementation of wasmtime::component APIs
2. **Advanced Linker** - Better import/export handling with proper resource lifetimes
3. **Async Support** - Async stores and async function calls

### Priority 2: Advanced Features

4. **Profiling** - Guest profiler integration
5. **Debugging** - Backtrace and DWARF debug info support
6. **Caching** - Compilation cache management
7. **GC Support** - Struct and array references

### Priority 3: Performance & Optimization

8. **Resource Pooling** - Better resource reuse
9. **Zero-copy** - Minimize data copying at boundaries
10. **Benchmarking** - Performance testing suite

## Contributing

When implementing new features:

1. Follow the existing module structure
2. Implement proper error handling with `Error` type
3. Use `Arc<Mutex<>>` for shared mutable state
4. Add tests in the module
5. Update this documentation
6. Add examples if appropriate

## License

MIT OR Apache-2.0
