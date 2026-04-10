#!/usr/bin/env bash
# Regenerate the interpreter dispatch tables from the vendored v86 submodule.
#
# Upstream v86 generates src/rust/gen/{interpreter,interpreter0f,jit,...}.rs
# at build time from Node.js scripts in vendor/v86/gen/. The --output-dir flag
# on those scripts is ignored; they always write inside the submodule. This
# script runs the two interpreter generators, copies the output into
# crates/v86-core/generated/, and restores the submodule to a clean state.
#
# Re-run this whenever the vendor/v86 submodule SHA is bumped. Requires Node.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
submodule="$repo_root/vendor/v86"
out_dir="$repo_root/crates/v86-core/generated"

if ! command -v node >/dev/null 2>&1; then
    echo "error: node is required to regenerate interpreter tables" >&2
    exit 1
fi

mkdir -p "$out_dir"

cd "$submodule"
./gen/generate_interpreter.js --output-dir build/ --table interpreter
./gen/generate_interpreter.js --output-dir build/ --table interpreter0f

cp src/rust/gen/interpreter.rs "$out_dir/interpreter.rs"
cp src/rust/gen/interpreter0f.rs "$out_dir/interpreter0f.rs"

git -C "$submodule" clean -fdx src/rust/gen/ >/dev/null

echo "regenerated:"
echo "  $out_dir/interpreter.rs"
echo "  $out_dir/interpreter0f.rs"
