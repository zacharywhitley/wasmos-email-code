# wasmtime-wit

WIT (WebAssembly Interface Types) interface definitions for the Wasmtime WebAssembly runtime engine.

## Overview

This project provides comprehensive WIT interfaces that expose the entire Wasmtime runtime API, allowing you to:

- Configure and create Wasmtime engines
- Compile and validate WebAssembly modules
- Instantiate modules with custom imports
- Execute WebAssembly functions
- Manage memory, tables, and globals
- Use the Component Model
- Integrate WASI (WebAssembly System Interface)
- Control execution with fuel metering and epoch interruption

## Structure

The WIT definitions are organized into focused interfaces matching Wasmtime's architecture:

### Core Runtime Interfaces

- **types.wit** - Core types (value types, trap codes, errors)
- **config.wit** - Engine configuration (optimization, proposals, limits, pooling allocator)
- **engine.wit** - Wasmtime engine creation and management
- **store.wit** - Per-instance execution context with fuel metering and resource limits
- **module.wit** - Module compilation, validation, serialization, and introspection
- **instance.wit** - Instance creation, exports access, and runtime objects (func, memory, table, global)
- **linker.wit** - Import resolution and module linking
- **world.wit** - Main world definition composing all interfaces

### Advanced Features

- **component.wit** - Component Model support (components, component instances, component linking)
- **wasi.wit** - WASI integration (stdio, environment, filesystem preopen)
- **profiling.wit** - Profiling and performance monitoring (guest profiler, sampling, JitDump, VTune, Perfmap)
- **debug.wit** - Debugging support (backtraces, frame inspection, DWARF debug info, source locations)
- **async.wit** - Async execution support (async stores, async calls, async instantiation)
- **cache.wit** - Compilation caching (cache configuration, statistics, management)
- **compiler.wit** - Advanced compiler configuration (Cranelift/Winch, code memory, ISA extensions)
- **trap.wit** - Trap handling and recovery (trap info, handlers, signal handling, guard pages)
- **limiter.wit** - Resource limiting and monitoring (memory/table growth callbacks, usage statistics)
- **gc.wit** - Garbage collection support (struct/array refs, GC stats, allocators)
- **logging.wit** - Logging and tracing (log levels, tracing spans, flamegraphs)
- **threads.wit** - Threading support (shared memory, thread spawning, atomic wait/notify)

## Features

### Engine Configuration
- Optimization levels (none, speed, speed_and_size)
- Cranelift compiler flags and settings
- WebAssembly proposals (reference-types, multi-value, bulk-memory, SIMD, threads, memory64, component-model)
- Pooling allocator for high-concurrency scenarios
- Async support and epoch interruption
- Memory configuration (static/dynamic, guard sizes, COW)

### Module Management
- Compile from binary or WAT text format
- Validate without compiling
- Serialize/deserialize compiled modules
- Introspect imports and exports
- Module type information (functions, tables, memories, globals)

### Execution Control
- Fuel metering for deterministic execution
- Epoch-based interruption
- WASM stack limits
- Resource limits (memory size, table elements, instance counts)

### Store & Instance
- Create stores with custom host state
- Instantiate modules via linker or direct imports
- Access exports (functions, memories, tables, globals)
- Call functions with typed arguments and results

### Linker
- Define host functions and module imports
- Alias exports between modules
- Automatic module linking
- WASI integration

### Component Model
- Compile and validate components
- Component instantiation and linking
- Rich value types (records, variants, enums, flags, resources)
- Component function calls

### WASI Support
- Configure stdio (inherit or custom streams)
- Set arguments and environment variables
- Preopened directories
- Easy linker integration

### Profiling & Performance
- Guest profiler for WebAssembly code
- Multiple profiling strategies (JitDump, VTune, Perfmap)
- Sampling configuration
- Performance monitoring

### Debugging
- WebAssembly backtraces with source locations
- Frame-by-frame inspection
- DWARF debug info parsing
- Trap information with detailed context
- Local variable inspection

### Async Execution
- Async stores for non-blocking execution
- Async function calls with polling
- Async instantiation
- Fuel yielding for cooperative multitasking

### Compilation Caching
- Cache compiled modules to disk
- Cache statistics and management
- Cleanup and verification
- Configurable compression levels

### Advanced Compilation
- Multiple compilation strategies (Cranelift, Winch)
- ISA extension control (AVX, SSE, etc.)
- Register allocator selection
- Code memory management
- Tiered compilation

### Trap Handling
- Detailed trap information
- Custom trap handlers
- Signal handling configuration
- Guard page management
- Recovery mechanisms

### Resource Management
- Memory and table growth callbacks
- Resource usage monitoring
- Async resource limiting
- Per-store limits builder
- Instance, table, and memory quotas

### Garbage Collection
- Struct and array reference types
- GC statistics and manual collection
- Pre-allocated type instances
- Extern references for host values

### Logging & Tracing
- Multiple log levels and formats
- Module-specific logging
- Tracing spans for performance tracking
- Flamegraph generation
- JSON and pretty-print output

### Threading
- Shared memory support
- WebAssembly thread spawning
- Atomic wait/notify operations
- Thread statistics
- Configurable thread limits and stack sizes

## Usage

### Generate Bindings

```bash
# Generate bindings for your language
wit-bindgen <language> wit/ --world wasmtime
```

### Example: Compile and Execute (Conceptual)

```wit
use wasmtime:runtime/config.{engine-config};
use wasmtime:runtime/engine.{engine};
use wasmtime:runtime/store.{store};
use wasmtime:runtime/module.{module};
use wasmtime:runtime/linker.{linker};
use wasmtime:runtime/instance.{instance};

// Create engine with configuration
let config = engine-config();
config.wasm-simd(true);
config.optimization-level("speed");
let engine = engine.from-config(config);

// Create store
let store = store(engine);

// Compile module
let module = module(engine, wasm-bytes)?;

// Create linker and define imports
let linker = linker(engine);
linker.define-func("env", "log", log-func)?;

// Instantiate
let instance = linker.instantiate(store, module)?;

// Call function
let func = instance.get-func(store, "run")?;
let results = func.call(store, [i32(42)])?;
```

### Example: WASI Integration (Conceptual)

```wit
use wasmtime:runtime/wasi.{wasi-ctx, add-to-linker};
use wasmtime:runtime/linker.{linker};

// Build WASI context
let wasi = wasi-ctx();
wasi.inherit-stdio();
wasi.args(["program", "--flag"]);
wasi.env("KEY", "value");
wasi.preopened-dir("/host/path", "/guest")?;
let ctx = wasi.build();

// Add to linker
let linker = linker(engine);
add-to-linker(linker, get-wasi-ctx-callback)?;

// Instantiate WASI module
let instance = linker.instantiate(store, wasi-module)?;
```

## Wasmtime Version

This WIT interface is designed to work with Wasmtime's current API surface. The interfaces track Wasmtime's features including:

- Core WebAssembly 2.0
- Reference Types
- Multi-value
- Bulk Memory Operations
- SIMD
- Threads
- Memory64
- Component Model
- WASI Preview 2

## Complete Feature Coverage

This WIT interface now provides comprehensive coverage of Wasmtime's runtime API:

✅ **Core Runtime** - Engine, Store, Module, Instance, Linker
✅ **Component Model** - Full component support with rich types
✅ **WASI** - System interface integration
✅ **Profiling** - JitDump, VTune, Perfmap strategies
✅ **Debugging** - Backtraces, DWARF info, frame inspection
✅ **Async** - Non-blocking execution support
✅ **Caching** - Compilation cache management
✅ **Advanced Compilation** - Cranelift/Winch, ISA extensions
✅ **Trap Handling** - Signal handling and recovery
✅ **Resource Limits** - Memory, table, instance quotas
✅ **Garbage Collection** - Struct/array refs, GC control
✅ **Logging & Tracing** - Spans, flamegraphs, structured logging
✅ **Threading** - Shared memory, atomic operations

## Contributing

Contributions welcome for:

- Additional Wasmtime APIs as they're added
- Language-specific binding improvements
- Example implementations and usage patterns
- Testing and validation tools
- Documentation improvements

## Rust Implementation

This repository includes:
1. **wasmtime-wit-impl** - Rust implementation of the WIT interfaces using the Wasmtime library
2. **wasmtime-cli** - WASI CLI application that emulates the native wasmtime CLI

### Building the Library

```bash
# Build the library
cargo build

# Run tests
cargo test

# Build release version
cargo build --release
```

### Running Library Examples

```bash
# Basic usage example
cargo run --example basic_usage

# WASI integration
cargo run --example wasi_example

# Advanced configuration
cargo run --example advanced_config
```

### Building the CLI

```bash
# Build the CLI
cd wasmtime-cli
cargo build --release

# The binary will be at target/release/wasmtime-cli
```

### Using the CLI

```bash
# Run a WebAssembly module
wasmtime-cli run module.wasm

# Compile a module
wasmtime-cli compile module.wasm

# With options
wasmtime-cli run --optimize --wasm-simd module.wasm

# Invoke specific function
wasmtime-cli run --invoke add add.wat

# See all options
wasmtime-cli --help
```

See [wasmtime-cli/README.md](wasmtime-cli/README.md) for complete CLI documentation.

### Implementation Status

**Core Features (Fully Implemented):**
- ✅ Engine configuration and management
- ✅ Module compilation and validation
- ✅ Store operations with fuel metering
- ✅ Instance creation and execution
- ✅ Memory, table, and global operations
- ✅ Linker for import resolution
- ✅ WASI integration

**Advanced Features (Stub/Partial):**
- 🚧 Component Model
- 🚧 Profiling and debugging
- 🚧 Async execution
- 🚧 Compilation caching
- 🚧 GC support
- 🚧 Threading

See [IMPLEMENTATION.md](IMPLEMENTATION.md) for detailed implementation documentation.

### Quick Start

```rust
use wasmtime_wit_impl::*;

// Create engine with configuration
let mut config = EngineConfig::new();
config.optimization_level("speed")?;
let engine = Engine::from_config(config);

// Create store
let store = Store::new(&engine);

// Compile module
let module = Module::from_wat(&engine, r#"
    (module
        (func (export "add") (param i32 i32) (result i32)
            local.get 0
            local.get 1
            i32.add
        )
    )
"#)?;

// Instantiate and call
let instance = Instance::new(&store, &module, &[])?;
let func = instance.get_func(&store, "add").unwrap();
let results = func.call(&store, &[Val::I32(10), Val::I32(32)])?;
```

## License

MIT OR Apache-2.0
