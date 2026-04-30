#!/usr/bin/env bash
# Build Docker images for controld and execd.
#
# Resolves symlinks in wireguard-core before building since
# Docker COPY can't follow symlinks outside the build context.

set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
BUILD_DIR="$REPO/.docker-build"

echo "=== Preparing build context ==="
rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR/crates"

# Copy crates with symlink resolution (cp -L follows symlinks)
cp -RL "$REPO/crates/wasmmachine-types" "$BUILD_DIR/crates/"
cp -RL "$REPO/crates/wasmmachine-controld" "$BUILD_DIR/crates/"
cp -RL "$REPO/crates/wasmmachine-execd" "$BUILD_DIR/crates/"
cp -RL "$REPO/crates/wireguard-core" "$BUILD_DIR/crates/"

echo "=== Building controld ==="
docker build -t wasmmachine-controld \
    -f "$REPO/crates/wasmmachine-controld/Dockerfile" \
    "$BUILD_DIR"

echo "=== Building execd ==="
docker build -t wasmmachine-execd \
    -f "$REPO/crates/wasmmachine-execd/Dockerfile" \
    "$BUILD_DIR"

rm -rf "$BUILD_DIR"

echo ""
echo "=== Images built ==="
docker images | grep wasmmachine
echo ""
echo "Run with docker compose:"
echo "  docker compose up"
echo ""
echo "Or individually:"
echo "  docker run -p 9090:9090 wasmmachine-controld"
echo "  docker run -p 9091:9091 wasmmachine-execd"
