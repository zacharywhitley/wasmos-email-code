#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# Fetch libtpms
SRC="${ROOT}/vendor/libtpms"
if [[ ! -d "${SRC}" ]]; then
  mkdir -p "$(dirname "${SRC}")"
  git clone --depth 1 --branch "v0.10.0" \
    "https://github.com/stefanberger/libtpms.git" "${SRC}"
  echo "Fetched libtpms v0.10.0."
else
  echo "libtpms already present."
fi

# Fetch OpenSSL
OPENSSL_SRC="${ROOT}/vendor/openssl"
if [[ ! -d "${OPENSSL_SRC}" ]]; then
  TMP=$(mktemp -d)
  curl -fsSL "https://github.com/openssl/openssl/releases/download/openssl-3.3.0/openssl-3.3.0.tar.gz" \
    -o "${TMP}/openssl.tar.gz"
  mkdir -p "${TMP}/x"
  tar xf "${TMP}/openssl.tar.gz" -C "${TMP}/x"
  mv "${TMP}/x"/* "${OPENSSL_SRC}"
  rm -rf "${TMP}"
  echo "Fetched OpenSSL 3.3.0."
else
  echo "OpenSSL already present."
fi
