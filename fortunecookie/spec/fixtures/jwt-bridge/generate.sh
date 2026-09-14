#!/usr/bin/env bash
# Regenerate the FC-0027 conformance fixture set.
#
# The generator is a Rust example under the fc-jwt-bridge crate; this
# script is the invocation contract implementations follow so the
# command is stable across cargo layout changes. Idempotent: two
# consecutive runs produce no git diff.
set -euo pipefail

# Locate the repo root from this script's own path so callers can run
# `bash generate.sh` from any cwd.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# spec/fixtures/jwt-bridge → three levels up is the repo root.
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"

cd "$REPO_ROOT/runtime"
cargo run --quiet -p fc-jwt-bridge --example gen_fixtures
