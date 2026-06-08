#!/bin/bash
# Test script for wasmtime-cli

set -e

echo "=== Wasmtime CLI Test Suite ==="
echo

# Build the CLI
echo "Building wasmtime-cli..."
cargo build --release
CLI="./target/release/wasmtime-cli"
echo "✓ Build complete"
echo

# Test 1: Version
echo "Test 1: Version check"
$CLI version
echo "✓ Test 1 passed"
echo

# Test 2: Help
echo "Test 2: Help output"
$CLI --help > /dev/null
echo "✓ Test 2 passed"
echo

# Test 3: Run add.wat
echo "Test 3: Run add.wat module"
$CLI run tests/modules/add.wat
echo "✓ Test 3 passed"
echo

# Test 4: Run with --invoke
echo "Test 4: Run add.wat with --invoke"
$CLI run --invoke add tests/modules/add.wat
echo "✓ Test 4 passed"
echo

# Test 5: Run memory.wat
echo "Test 5: Run memory.wat module"
$CLI run tests/modules/memory.wat
echo "✓ Test 5 passed"
echo

# Test 6: Run fibonacci.wat
echo "Test 6: Run fibonacci.wat module"
$CLI run tests/modules/fibonacci.wat
echo "✓ Test 6 passed"
echo

# Test 7: Compile module
echo "Test 7: Compile add.wat to .cwasm"
$CLI compile tests/modules/add.wat -o tests/modules/add.cwasm
if [ -f tests/modules/add.cwasm ]; then
    echo "✓ Test 7 passed (compiled module created)"
    rm tests/modules/add.cwasm
else
    echo "✗ Test 7 failed (no .cwasm file)"
    exit 1
fi
echo

# Test 8: Optimization flag
echo "Test 8: Run with optimization"
$CLI run --optimize tests/modules/add.wat
echo "✓ Test 8 passed"
echo

# Test 9: WebAssembly flags
echo "Test 9: Run with WASM feature flags"
$CLI run --wasm-simd --wasm-bulk-memory tests/modules/add.wat
echo "✓ Test 9 passed"
echo

# Test 10: Fuel metering
echo "Test 10: Run with fuel metering"
$CLI run --fuel 1000000 tests/modules/fibonacci.wat
echo "✓ Test 10 passed"
echo

# Test 11: Config new
echo "Test 11: Create configuration file"
$CLI config new
if [ -f wasmtime.toml ]; then
    echo "✓ Test 11 passed (config file created)"
    rm wasmtime.toml
else
    echo "✗ Test 11 failed (no config file)"
    exit 1
fi
echo

# Test 12: Settings
echo "Test 12: Show settings"
$CLI settings > /dev/null
echo "✓ Test 12 passed"
echo

echo "=== All tests passed! ==="
