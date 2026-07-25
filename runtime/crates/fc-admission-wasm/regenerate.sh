#!/usr/bin/env bash
# Regenerate the fc-admission-wasm shipped bytes.
#
# Builds the sibling fc-admission-component crate as a wasm component,
# copies the resulting .wasm into this crate's dist/ directory, and
# prints the byte size + SHA-256 for auditability. Run this whenever
# fc-admission-component changes and commit the updated
# dist/fc_admission.wasm alongside the version bump on this crate.
#
# Requirements:
# - cargo-component installed (cargo install cargo-component)
# - rustup target add wasm32-unknown-unknown
#
# Usage:
#   cd runtime/crates/fc-admission-wasm && ./regenerate.sh
#
# The script is intentionally not a build.rs step — that would drag
# cargo-component into every downstream consumer's build, defeating
# the purpose of the distribution wrapper.

set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
component_dir="${script_dir}/../fc-admission-component"
built_wasm="${component_dir}/target/wasm32-unknown-unknown/release/fc_admission_component.wasm"
dist_wasm="${script_dir}/dist/fc_admission.wasm"

if ! command -v cargo-component >/dev/null 2>&1; then
    echo "error: cargo-component not installed" >&2
    echo "  install with: cargo install cargo-component" >&2
    exit 1
fi

echo "==> building fc-admission-component (release)"
(cd "${component_dir}" && cargo component build --release)

if [[ ! -f "${built_wasm}" ]]; then
    echo "error: expected wasm at ${built_wasm} after build" >&2
    exit 1
fi

mkdir -p "${script_dir}/dist"
cp "${built_wasm}" "${dist_wasm}"

size_bytes=$(wc -c < "${dist_wasm}" | tr -d ' ')
if command -v shasum >/dev/null 2>&1; then
    sha256=$(shasum -a 256 "${dist_wasm}" | awk '{print $1}')
elif command -v sha256sum >/dev/null 2>&1; then
    sha256=$(sha256sum "${dist_wasm}" | awk '{print $1}')
else
    echo "error: neither shasum nor sha256sum available" >&2
    exit 1
fi

echo
echo "==> shipped ${dist_wasm}"
echo "    size:   ${size_bytes} bytes"
echo "    sha256: ${sha256}"
echo
echo "Next steps:"
echo "  1. Run 'cargo test -p fc-admission-wasm' to verify the new wasm parses"
echo "     and exports wasmos:admission/control@0.1.0."
echo "  2. Commit dist/fc_admission.wasm alongside any Cargo.toml version bump."
echo "  3. The SHA256_HEX constant is derived from the file at compile time;"
echo "     no manual edit is required."
