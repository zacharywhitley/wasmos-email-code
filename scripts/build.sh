#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASI_SDK="${WASI_SDK_PATH:-${ROOT}/vendor/wasi-sdk-33}"
[[ -d "${WASI_SDK}" ]] || WASI_SDK="/opt/wasi-sdk-33"
BUILD="${ROOT}/build"
INSTALL="${BUILD}/install"

LIBTPMS_SRC="${ROOT}/vendor/libtpms"
OPENSSL_SRC="${ROOT}/vendor/openssl"

[[ -d "${LIBTPMS_SRC}" ]] || { echo "Source not found. Run: make fetch" >&2; exit 1; }
[[ -d "${WASI_SDK}" ]]    || { echo "wasi-sdk not found. Set WASI_SDK_PATH." >&2; exit 1; }

export CC="${WASI_SDK}/bin/clang"
export CXX="${WASI_SDK}/bin/clang++"
export AR="${WASI_SDK}/bin/llvm-ar"
export NM="${WASI_SDK}/bin/llvm-nm"
export RANLIB="${WASI_SDK}/bin/llvm-ranlib"
export STRIP="${WASI_SDK}/bin/llvm-strip"
export CFLAGS="--target=wasm32-wasip2 -O2 -fPIC -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_GETPID -Dtimegm=mktime -DHAVE_FORK=0"
export CXXFLAGS="${CFLAGS}"
export LDFLAGS="-lwasi-emulated-signal -lwasi-emulated-process-clocks -lwasi-emulated-mman -lwasi-emulated-getpid"
NJOBS=$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)

mkdir -p "${BUILD}" "${INSTALL}"

# ── Step 1: Build OpenSSL ──────────────────────────────────────────────
if [[ ! -f "${INSTALL}/lib/libcrypto.a" ]]; then
  echo "==> Building OpenSSL for WASI..."
  cd "${OPENSSL_SRC}"

  # Clean any previous failed configure
  [[ -f Makefile ]] && make distclean 2>/dev/null || true

  # OpenSSL Configure for WASI cross-compilation
  # -Dtimegm=mktime: timegm not in wasi-libc; mktime is equivalent (no TZ in WASI)
  # -DHAVE_FORK=0: no fork in WASI
  # --with-rand-seed=getrandom: WASI provides getrandom
  ./Configure linux-generic32 \
    --prefix="${INSTALL}" \
    --cross-compile-prefix="" \
    --with-rand-seed=getrandom \
    no-shared no-dso no-engine no-tests no-sock no-ui-console \
    no-asm no-threads no-async \
    CC="${CC}" \
    AR="${AR}" \
    RANLIB="${RANLIB}" \
    CFLAGS="${CFLAGS} -DNO_SYSLOG -DOPENSSL_NO_SECURE_MEMORY" \
    LDFLAGS="${LDFLAGS}"

  make -j"${NJOBS}" -k build_libs
  make install_dev
  echo "==> OpenSSL installed."
else
  echo "==> OpenSSL already built."
fi

# ── Step 2: Build libtpms ──────────────────────────────────────────────
if [[ ! -f "${INSTALL}/lib/libtpms.a" ]]; then
  echo "==> Building libtpms for WASI..."
  # -DNO_LONGJMP: use libtpms's built-in error propagation instead of
  #   setjmp/longjmp, avoiding WASM exception handling dependency that
  #   is only supported on x86_64 cranelift.
  # -isystem .../wasi-shims: provide a stub setjmp.h that satisfies the
  #   compiler without requiring WASM exception handling support.
  # -D__linux__ -D__unix__: libtpms uses these for OS detection in
  #   TpmProfile_Common.h (endianness) and simulator_sysheaders.h (POSIX types).
  #   wasi-sdk 32 provides all required headers (endian.h, pthread.h, sys/socket.h).
  export CFLAGS="-isystem ${ROOT}/src/wasi-shims ${CFLAGS} -I${INSTALL}/include -DNO_LONGJMP -D__linux__ -D__unix__"
  export LDFLAGS="${LDFLAGS} -L${INSTALL}/lib"

  cd "${LIBTPMS_SRC}"
  [[ -f configure ]] || autoreconf -fi
  ./configure --host=wasm32-wasi --prefix="${INSTALL}" \
    --enable-static --disable-shared \
    --with-tpm2 --with-openssl \
    CRYPTO_CFLAGS="-I${INSTALL}/include" \
    CRYPTO_LIBS="-L${INSTALL}/lib -lssl -lcrypto"
  make -j"${NJOBS}"
  make install
  echo "==> libtpms installed."
else
  echo "==> libtpms already built."
fi
