#!/usr/bin/env bash
# FC-FV-08 — stub out the sibling-repo path deps so a clean CI
# checkout can parse the wasmos workspace manifest.
#
# The main wasmos Cargo.toml references four crates in sibling
# repos (`../secure-log`, `../datalink`, `../sqlink`,
# `../ducklink`) that live beside the wasmos checkout on the dev
# workstation but are absent in a clean CI container. The FC-FV
# campaign doesn't BUILD any of those packages — but cargo's
# workspace resolver reads every member's Cargo.toml during
# resolve, so a `cargo build -p cm-verification` fails on the
# missing paths unless the siblings are present.
#
# This script creates minimal stub Cargo.toml + src/lib.rs for
# each referenced sibling path. The stubs satisfy the resolver
# without pulling in the real sources. The FC-FV-08 pr-tier job
# doesn't need the real sibling code — only the workspace parse.
# Jobs that DO need the real sibling code (zerofs-composition in
# ci.yml) clone the real repo instead, as that job demonstrates.

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WASMOS_ROOT="$(cd "$HERE/../../.." && pwd)"
PARENT="$(cd "$WASMOS_ROOT/.." && pwd)"

make_stub() {
  local path="$1"
  local name="$2"
  if [ -d "$path" ]; then
    return 0   # Real sibling present — nothing to stub.
  fi
  mkdir -p "$path/src"
  cat > "$path/Cargo.toml" <<EOF
[package]
name = "$name"
version = "0.0.0"
edition = "2021"
publish = false

[lib]
path = "src/lib.rs"
EOF
  echo "// FC-FV-08 stub for CI workspace-parse. Real sources at the sibling repo." > "$path/src/lib.rs"
  echo "stubbed $path (as crate '$name')"
}

make_stub "$PARENT/secure-log/crates/secure-log"         secure-log
make_stub "$PARENT/secure-log/crates/secure-log-sqlite"  secure-log-sqlite
make_stub "$PARENT/datalink/crates/datalink-contract"    datalink-contract
make_stub "$PARENT/datalink/crates/datalink-dynlink"     datalink-dynlink
make_stub "$PARENT/sqlink/sqlite-wasm/core"              sqlite-component-core
make_stub "$PARENT/ducklink/crates/ducklink-runtime"     ducklink-runtime
# fortunecookie/runtime nested workspace references passkey-server
# via `../../../../../passkey-server`. Stub it so the FC-FV workflow
# can parse the fortunecookie runtime workspace cleanly.
make_stub "$PARENT/passkey-server"                       passkey-server
