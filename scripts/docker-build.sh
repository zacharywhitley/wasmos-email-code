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
cp -RL "$REPO/crates/webmachine-types" "$BUILD_DIR/crates/"
cp -RL "$REPO/crates/webmachine-controld" "$BUILD_DIR/crates/"
cp -RL "$REPO/crates/webmachine-execd" "$BUILD_DIR/crates/"
cp -RL "$REPO/crates/wireguard-core" "$BUILD_DIR/crates/"

echo "=== Building controld ==="
docker build -t webmachine-controld \
    -f "$REPO/crates/webmachine-controld/Dockerfile" \
    "$BUILD_DIR"

echo "=== Building execd ==="
docker build -t webmachine-execd \
    -f "$REPO/crates/webmachine-execd/Dockerfile" \
    "$BUILD_DIR"

rm -rf "$BUILD_DIR"

echo ""
echo "=== Images built ==="
docker images | grep webmachine
echo ""
echo "Run with docker compose:"
echo "  docker compose up"
echo ""
echo "Or individually:"
echo "  docker run -p 9090:9090 webmachine-controld"
echo "  docker run -p 9091:9091 webmachine-execd"
