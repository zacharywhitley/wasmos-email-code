# browser-wasi top-level recipes.
#
# Mirrors the wasmos `justfile` shape for adapter-wasm-cm — bare
# `cargo build --target wasm32-unknown-unknown --release` plus
# `wasm-tools component new`, sidestepping cargo-component's internal
# wit-bindgen pin. See lib.rs / ADR-0005 for the design rationale.

set shell := ["bash", "-cu"]

WASM_TARGET := "wasm32-unknown-unknown"
TARGET_DIR := "target/" + WASM_TARGET + "/release"
DIST_DIR := "dist"
CDYLIB := TARGET_DIR + "/browser_wasi.wasm"
COMPONENT := TARGET_DIR + "/browser_wasi.component.wasm"

# Default recipe — host-side workspace check. wit-bindgen codegen is
# gated behind `#[cfg(target_family = "wasm")]` in lib.rs so host
# `cargo check` succeeds without generating bindings.
default: check

check:
    cargo check --workspace --all-targets

# Full bridge build. Two-step:
#   (1) cargo build the crate as a wasm32 cdylib
#   (2) wasm-tools component new — wrap the core module in a component,
#       promoting `browser:*` / `wasi:*` core imports/exports to their
#       CM-typed shapes so downstream `wac plug` composes cleanly.
build:
    cargo build -p browser-wasi --target {{WASM_TARGET}} --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new {{CDYLIB}} -o {{COMPONENT}}
    @echo "browser-wasi componentized:"
    @ls -la {{COMPONENT}}

# Validate the componentized bridge — matches wasmos's
# `validate-adapter-wasm-cm` recipe. Prints the exported WIT so drift
# in export surface is visible in the recipe log.
validate: build
    wasm-tools validate {{COMPONENT}}
    wasm-tools component wit {{COMPONENT}} | head -80

# Publish the componentized bridge to `dist/` for downstream loaders
# (wasmbrowsers, wasmworkers) to consume without a source checkout.
dist: build
    @mkdir -p {{DIST_DIR}}
    cp {{COMPONENT}} {{DIST_DIR}}/browser-wasi.component.wasm
    @echo "dist:"
    @ls -la {{DIST_DIR}}/browser-wasi.component.wasm

# Clean the bridge's build artefacts only.
clean:
    rm -f {{CDYLIB}}
    rm -f {{COMPONENT}}
    rm -f {{DIST_DIR}}/browser-wasi.component.wasm
