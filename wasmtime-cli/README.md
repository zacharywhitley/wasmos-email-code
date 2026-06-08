# Wasmtime CLI Emulation

A WASI CLI application that emulates the native Wasmtime CLI using the wasmtime-wit-impl library.

## Features

This CLI application provides the following commands, matching the native wasmtime CLI:

### ✅ Implemented Commands

- **`run`** - Execute WebAssembly modules
  - WAT and WASM support
  - Custom function invocation with `--invoke`
  - WebAssembly proposal flags
  - Fuel metering
  - WASI support
  - Argument passing

- **`compile`** - AOT compilation to `.cwasm` format
  - Serialization of compiled modules
  - Optimization control
  - Custom output paths

- **`config`** - Configuration management
  - `config new` - Create configuration template
  - `config show` - Display current configuration

- **`settings`** - Display available Cranelift settings

- **`version`** - Show version information

### 🚧 Stub Implementation

- **`wast`** - Execute WebAssembly test scripts (planned)

## Installation

```bash
cd wasmtime-cli
cargo build --release
```

The binary will be at `target/release/wasmtime-cli`.

## Usage

### Run a WebAssembly Module

```bash
# Basic execution
wasmtime-cli module.wasm

# Or explicitly use run command
wasmtime-cli run module.wasm

# With optimization
wasmtime-cli run --optimize module.wasm

# Enable WebAssembly proposals
wasmtime-cli run --wasm-simd --wasm-bulk-memory module.wasm

# Call specific function
wasmtime-cli run --invoke add module.wasm

# With fuel metering
wasmtime-cli run --fuel 1000000 module.wasm

# Pass arguments to the module
wasmtime-cli run module.wasm arg1 arg2 arg3
```

### Compile Module

```bash
# Compile to .cwasm
wasmtime-cli compile module.wasm

# With custom output
wasmtime-cli compile module.wasm -o output.cwasm

# With optimization
wasmtime-cli compile --optimize module.wasm
```

### Configuration

```bash
# Create configuration file
wasmtime-cli config new

# Show current configuration
wasmtime-cli config show
```

### Other Commands

```bash
# Show compiler settings
wasmtime-cli settings

# Show version
wasmtime-cli version
wasmtime-cli -V

# Show help
wasmtime-cli --help
wasmtime-cli run --help
```

## Command-Line Options

### Run Command

```
wasmtime-cli run [OPTIONS] <MODULE> [ARGS]...

Arguments:
  <MODULE>     WebAssembly module to run (.wasm or .wat)
  [ARGS]...    Arguments to pass to the module

Options:
  --invoke <FUNCTION>         Name of function to run (default: _start)
  -O, --optimize              Enable optimization
  --wasm-simd                 Enable SIMD proposal
  --wasm-multi-value          Enable multi-value proposal
  --wasm-bulk-memory          Enable bulk-memory proposal
  --wasm-reference-types      Enable reference types proposal
  --wasm-threads              Enable threads proposal
  --wasm-memory64             Enable memory64 proposal
  --wasm-component-model      Enable component model
  --fuel <AMOUNT>             Enable fuel metering with amount
  --epoch-interruption        Enable epoch-based interruption
  -h, --help                  Print help
```

### Compile Command

```
wasmtime-cli compile [OPTIONS] <MODULE>

Arguments:
  <MODULE>    WebAssembly module to compile

Options:
  -o, --output <FILE>    Output file (default: MODULE.cwasm)
  -O, --optimize         Enable optimization
  -h, --help             Print help
```

## Examples

### Example 1: Simple Addition Module

Create a WAT file (`add.wat`):

```wat
(module
  (func (export "add") (param i32 i32) (result i32)
    local.get 0
    local.get 1
    i32.add
  )
)
```

Run it:

```bash
wasmtime-cli run --invoke add add.wat
```

### Example 2: WASI Hello World

Create a WAT file with WASI imports (`hello.wat`):

```wat
(module
  (import "wasi_snapshot_preview1" "fd_write"
    (func $fd_write (param i32 i32 i32 i32) (result i32)))

  (memory (export "memory") 1)

  (func (export "_start")
    ;; Implementation would write to stdout
    nop
  )
)
```

Run it:

```bash
wasmtime-cli run hello.wat
```

### Example 3: Compile and Cache

```bash
# Compile module
wasmtime-cli compile --optimize my-module.wasm

# Creates my-module.cwasm

# The compiled module can be loaded faster in subsequent runs
```

### Example 4: Fuel Metering

```bash
# Run with limited fuel
wasmtime-cli run --fuel 10000 compute-intensive.wasm

# If the module consumes all fuel, it will trap
# Otherwise, shows remaining fuel
```

## Configuration File

Create a configuration file with `wasmtime-cli config new`:

```toml
# Wasmtime Configuration File

[optimization]
level = "speed"
parallel = true

[wasm]
reference-types = true
multi-value = true
bulk-memory = true
simd = true
threads = false
memory64 = false
component-model = false

[limits]
max-memory-size = 1073741824  # 1GB
max-wasm-stack = 524288         # 512KB

[execution]
fuel = false
epoch-interruption = false
```

## Differences from Native Wasmtime

This emulation provides the core functionality of the native wasmtime CLI but with some limitations:

**Implemented:**
- ✅ Module execution (run)
- ✅ AOT compilation (compile)
- ✅ Configuration management
- ✅ WebAssembly proposal flags
- ✅ Fuel metering
- ✅ WASI basic support
- ✅ WAT text format support

**Not Yet Implemented:**
- 🚧 WAST test script execution
- 🚧 `serve` command (WASI HTTP)
- 🚧 `explore` command (HTML exploration)
- 🚧 `objdump` command
- 🚧 Advanced WASI features
- 🚧 Component model execution
- 🚧 Detailed profiling

## Development

```bash
# Build in development mode
cargo build

# Run tests
cargo test

# Build optimized release
cargo build --release

# Run with cargo
cargo run -- run module.wasm
cargo run -- --help
```

## Architecture

The CLI is built on top of the `wasmtime-wit-impl` library which provides Rust bindings to the WIT-defined Wasmtime interfaces.

```
wasmtime-cli
    ↓ uses
wasmtime-wit-impl
    ↓ wraps
wasmtime (native Rust library)
```

## License

MIT OR Apache-2.0
