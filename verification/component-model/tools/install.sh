#!/usr/bin/env bash
# Install the pinned TLA+/TLC toolchain for component-model
# verification. Idempotent. See verification/component-model/README.md
# and ADR-0037 FV-008.
#
# This script is opt-in: no CI job runs it automatically. The default
# PR verification tier (manifest validation + Rust replay) does not
# need the TLA+ tools installed.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PINS="$HERE/toolchain.json"
DEST="$HERE/_install"
mkdir -p "$DEST"

TLA_URL="$(sed -n 's/.*"source": "\(.*tla2tools.jar\)".*/\1/p' "$PINS" | head -n1)"
TLA_JAR="$DEST/tla2tools.jar"

if [[ ! -f "$TLA_JAR" ]]; then
  echo "fetching tla2tools from $TLA_URL"
  if command -v curl >/dev/null; then
    curl -fsSL "$TLA_URL" -o "$TLA_JAR"
  elif command -v wget >/dev/null; then
    wget -q "$TLA_URL" -O "$TLA_JAR"
  else
    echo "neither curl nor wget available; cannot fetch tla2tools" >&2
    exit 2
  fi
fi

SHA=$(shasum -a 256 "$TLA_JAR" | awk '{print $1}')
echo "tla2tools.jar sha256=$SHA" > "$DEST/manifest.lock"

if ! command -v java >/dev/null; then
  cat >&2 <<EOF
Java was not found on PATH. Install a Java 21 JDK (temurin recommended)
and re-run this script.

  macOS:   brew install --cask temurin@21
  Linux:   see https://adoptium.net/en-GB/temurin/releases/
EOF
  exit 2
fi

if ! command -v z3 >/dev/null; then
  echo "note: z3 not found on PATH. Not required for the current" >&2
  echo "verification tier; needed once FV-WP11 lands." >&2
fi

cat <<EOF
Toolchain installed under $DEST.

To invoke TLC manually:
  java -cp $TLA_JAR tlc2.TLC \\
      -config verification/component-model/tla/ResourceLifecycle.small.cfg \\
      verification/component-model/tla/ResourceLifecycle.tla
EOF
