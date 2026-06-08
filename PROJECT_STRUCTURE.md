# Project Structure

## Overview

This project provides a comprehensive WIT interface for the Wasmtime WebAssembly runtime and includes a Rust implementation.

```
wasmtime-wit/
├── wit/                        # WIT interface definitions
│   ├── types.wit              # Core types and error handling
│   ├── config.wit             # Engine configuration
│   ├── engine.wit             # Engine management
│   ├── store.wit              # Store and resource management
│   ├── module.wit             # Module compilation
│   ├── instance.wit           # Instance and runtime objects
│   ├── linker.wit             # Import linking
│   ├── component.wit          # Component Model support
│   ├── wasi.wit               # WASI integration
│   ├── profiling.wit          # Profiling support
│   ├── debug.wit              # Debugging support
│   ├── async.wit              # Async execution
│   ├── cache.wit              # Compilation caching
│   ├── compiler.wit           # Advanced compiler config
│   ├── trap.wit               # Trap handling
│   ├── limiter.wit            # Resource limiting
│   ├── gc.wit                 # Garbage collection
│   ├── logging.wit            # Logging and tracing
│   ├── threads.wit            # Threading support
│   └── world.wit              # Main world definition
│
├── src/                       # Rust implementation
│   ├── lib.rs                 # Library entry point
│   ├── types.rs               # Type conversions
│   ├── config.rs              # Engine configuration impl
│   ├── engine.rs              # Engine management impl
│   ├── store.rs               # Store operations impl
│   ├── module.rs              # Module compilation impl
│   ├── instance.rs            # Instance operations impl
│   ├── linker.rs              # Linker impl
│   ├── component.rs           # Component Model (stub)
│   ├── wasi.rs                # WASI integration impl
│   ├── profiling.rs           # Profiling (stub)
│   ├── debug.rs               # Debugging (stub)
│   ├── async_impl.rs          # Async (stub)
│   ├── cache.rs               # Caching (stub)
│   ├── compiler.rs            # Compiler (stub)
│   ├── trap.rs                # Trap handling (stub)
│   ├── limiter.rs             # Resource limiting (stub)
│   ├── gc.rs                  # GC (stub)
│   ├── logging.rs             # Logging (stub)
│   └── threads.rs             # Threading (stub)
│
├── examples/                  # Usage examples
│   ├── basic_usage.rs         # Basic compilation and execution
│   ├── wasi_example.rs        # WASI integration
│   └── advanced_config.rs     # Advanced configuration
│
├── Cargo.toml                 # Rust package manifest
├── build.rs                   # Build script (WIT binding generation)
├── README.md                  # Main documentation
├── IMPLEMENTATION.md          # Implementation details
├── PROJECT_STRUCTURE.md       # This file
└── .gitignore                 # Git ignore rules
```

## WIT Interfaces (wit/)

### Core Runtime

**types.wit** - Fundamental types
- `val-type` - WebAssembly value types (i32, i64, f32, f64, v128, funcref, externref)
- `val` - Runtime values for function calls
- `trap-code` - Trap classification
- `error` - Error type with trap information

**config.wit** - Engine configuration
- `engine-config` - Comprehensive engine settings
- WebAssembly proposal toggles
- Optimization levels
- Cranelift compiler flags
- Memory configuration
- Pooling allocator

**engine.wit** - Engine lifecycle
- `engine` - Runtime engine resource
- Epoch management

**store.wit** - Execution context
- `store` - Per-instance execution state
- Fuel metering
- Epoch deadlines
- Resource limits

**module.wit** - Module handling
- `module` - Compiled WebAssembly module
- Compilation (binary/WAT)
- Validation
- Serialization/deserialization
- Import/export introspection

**instance.wit** - Runtime objects
- `instance` - Instantiated module
- `func` - WebAssembly function
- `memory` - Linear memory
- `table` - Reference table
- `global` - Global variable

**linker.wit** - Import resolution
- `linker` - Import registry
- Host function definition
- Module linking
- Aliasing

### Advanced Features

**component.wit** - Component Model
- Component compilation and instantiation
- Rich value types (records, variants, enums, flags)
- Component linking

**wasi.wit** - System Interface
- WASI context configuration
- stdio, args, environment
- Preopened directories

**profiling.wit** - Performance monitoring
- Guest profiler
- Profiling strategies (JitDump, VTune, Perfmap)
- Sampling configuration

**debug.wit** - Debugging support
- WebAssembly backtraces
- Frame inspection
- DWARF debug info
- Trap information

**async.wit** - Async execution
- Async stores
- Async function calls
- Polling interface

**cache.wit** - Compilation caching
- Cache configuration
- Statistics and management
- Cleanup operations

**compiler.wit** - Compiler control
- Compilation strategies (Cranelift, Winch)
- ISA extensions
- Register allocator selection
- Tiered compilation

**trap.wit** - Trap handling
- Trap creation and inspection
- Signal handling
- Guard pages
- Recovery mechanisms

**limiter.wit** - Resource management
- Resource limiters with callbacks
- Usage monitoring
- Growth control

**gc.wit** - Garbage collection
- Struct and array references
- GC statistics
- Manual collection

**logging.wit** - Logging & tracing
- Log levels and formats
- Tracing spans
- Flamegraph generation

**threads.wit** - Threading
- Shared memory
- Thread spawning
- Atomic wait/notify

## Rust Implementation (src/)

### Fully Implemented Modules

**lib.rs** - Main entry point
- Module organization
- Global resource management
- Re-exports

**types.rs** - Type conversions
- WIT ↔ Wasmtime type mapping
- Value conversion
- Error handling

**config.rs** - Engine configuration
- All configuration options
- Validation and defaults

**engine.rs** - Engine management
- Engine creation
- Epoch control

**store.rs** - Store operations
- Fuel metering
- Epoch deadlines
- Resource limits

**module.rs** - Module operations
- Compilation
- Validation
- Serialization
- Introspection

**instance.rs** - Runtime objects
- Instance management
- Function calls
- Memory access
- Table operations
- Global access

**linker.rs** - Linker operations
- Import definition
- Instantiation
- Aliasing

**wasi.rs** - WASI integration
- Context building
- stdio configuration
- Environment setup

### Stub Implementations

The following modules have placeholder implementations:
- component.rs
- profiling.rs
- debug.rs
- async_impl.rs
- cache.rs
- compiler.rs
- trap.rs
- limiter.rs
- gc.rs
- logging.rs
- threads.rs

## Examples (examples/)

**basic_usage.rs**
- Engine creation and configuration
- Module compilation
- Instance creation
- Function calls
- Memory operations

**wasi_example.rs**
- WASI context setup
- stdio configuration
- Arguments and environment

**advanced_config.rs**
- Comprehensive configuration
- WebAssembly proposals
- Optimization settings
- Memory limits
- Fuel metering

## Build System

**Cargo.toml**
- Dependencies (wasmtime, wasmtime-wasi, wit-bindgen)
- Library configuration
- Example definitions

**build.rs**
- WIT binding generation
- Build-time code generation

## Documentation

**README.md** - Main documentation
- Project overview
- Feature list
- Usage examples
- Implementation status

**IMPLEMENTATION.md** - Technical details
- Architecture overview
- Implementation status
- Design decisions
- API examples
- Future work

**PROJECT_STRUCTURE.md** - This file
- Directory structure
- File descriptions
- Module organization

## Development Workflow

1. **Define WIT interfaces** in `wit/`
2. **Implement in Rust** in `src/`
3. **Add examples** in `examples/`
4. **Update documentation** in README.md and IMPLEMENTATION.md
5. **Test** with `cargo test`
6. **Build** with `cargo build`

## Key Technologies

- **WIT** (WebAssembly Interface Types) - Interface definition language
- **Wasmtime** - WebAssembly runtime
- **wit-bindgen** - Binding generator
- **Rust** - Implementation language

## Next Steps

See IMPLEMENTATION.md for detailed roadmap and contribution guidelines.
