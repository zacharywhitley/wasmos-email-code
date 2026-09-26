#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="34"
INSTALL_DIR="${ROOT}/vendor/wasi-sdk-${VERSION}"

if [[ -x "${INSTALL_DIR}/bin/clang" ]]; then
  echo "wasi-sdk ${VERSION} already installed at ${INSTALL_DIR}"
  echo "export WASI_SDK_PATH=${INSTALL_DIR}"
  exit 0
fi

# Detect platform
OS="$(uname -s)"
ARCH="$(uname -m)"

case "${OS}-${ARCH}" in
  Linux-x86_64)   PLATFORM="x86_64-linux" ;;
  Linux-aarch64)  PLATFORM="arm64-linux" ;;
  Darwin-x86_64)  PLATFORM="x86_64-macos" ;;
  Darwin-arm64)   PLATFORM="arm64-macos" ;;
  *)
    echo "Unsupported platform: ${OS}-${ARCH}" >&2
    exit 1
    ;;
esac

URL="https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-${VERSION}/wasi-sdk-${VERSION}.0-${PLATFORM}.tar.gz"

echo "==> Downloading wasi-sdk ${VERSION} for ${PLATFORM}..."
TMP=$(mktemp -d)
trap 'rm -rf "${TMP}"' EXIT

curl -fsSL "${URL}" -o "${TMP}/wasi-sdk.tar.gz"

echo "==> Extracting to ${INSTALL_DIR}..."
mkdir -p "${INSTALL_DIR}"
tar xf "${TMP}/wasi-sdk.tar.gz" -C "${INSTALL_DIR}" --strip-components=1

echo "==> Installed wasi-sdk ${VERSION}."
echo ""
echo "To use, either:"
echo "  export WASI_SDK_PATH=${INSTALL_DIR}"
echo "or:"
echo "  make build  # scripts auto-detect vendor/wasi-sdk-${VERSION}"
