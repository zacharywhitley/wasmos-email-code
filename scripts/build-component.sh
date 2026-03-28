#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASI_SDK="${WASI_SDK_PATH:-${ROOT}/vendor/wasi-sdk-32}"
[[ -d "${WASI_SDK}" ]] || WASI_SDK="/opt/wasi-sdk-32"
DIST="${ROOT}/dist"
LIB="${ROOT}/build/install/lib"
INC="${ROOT}/build/install/include"
GEN="${ROOT}/build/gen"
WIT="${ROOT}/wit"

[[ -d "${LIB}" ]] || { echo "Libraries not found. Run: make build" >&2; exit 1; }

mkdir -p "${DIST}" "${GEN}"

# ── Step 1: Generate C bindings from WIT ───────────────────────────────
if command -v wit-bindgen &>/dev/null; then
  echo "==> Generating WIT bindings..."
  wit-bindgen c "${WIT}" --world software-tpm --out-dir "${GEN}"
else
  echo "wit-bindgen not found. Skipping codegen." >&2
  exit 1
fi

# ── Step 2: Compile shim + bindings ────────────────────────────────────
echo "==> Compiling shim..."
CFLAGS="--target=wasm32-wasip2 -O2 -fPIC -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_GETPID"

"${WASI_SDK}/bin/clang" ${CFLAGS} \
  -I"${INC}" -I"${GEN}" \
  -c "${ROOT}/src/shim.c" -o "${GEN}/shim.o"

"${WASI_SDK}/bin/clang" ${CFLAGS} \
  -I"${INC}" -I"${GEN}" \
  -c "${ROOT}/src/callbacks.c" -o "${GEN}/callbacks.o"

# Compile generated bindings
for c in "${GEN}"/*.c; do
  [[ -f "${c}" ]] || continue
  obj="${c%.c}.o"
  [[ -f "${obj}" ]] && continue
  "${WASI_SDK}/bin/clang" ${CFLAGS} -I"${GEN}" -c "${c}" -o "${obj}"
done

# ── Step 3: Link into core WASM module ────────────────────────────────
echo "==> Linking core module..."
OBJ_FILES=()
for o in "${GEN}"/*.o; do
  [[ -f "${o}" ]] && OBJ_FILES+=("${o}")
done

"${WASI_SDK}/bin/clang" --target=wasm32-wasip2 -mexec-model=reactor \
  -Wl,--no-entry \
  -Wl,--export-all \
  "${OBJ_FILES[@]}" \
  -Wl,--whole-archive "${LIB}/libtpms.a" -Wl,--no-whole-archive \
  "${LIB}/libssl.a" "${LIB}/libcrypto.a" \
  -lwasi-emulated-signal -lwasi-emulated-process-clocks \
  -lwasi-emulated-mman -lwasi-emulated-getpid \
  -lsetjmp \
  -o "${DIST}/tpm-core.wasm"

echo "Core module: ${DIST}/tpm-core.wasm"

# ── Step 4: Verify component ──────────────────────────────────────────
# wasm32-wasip2 target produces a component directly (no embed/new needed)
cp "${DIST}/tpm-core.wasm" "${DIST}/tpm.component.wasm"

if command -v wasm-tools &>/dev/null; then
  echo "==> Verifying component WIT..."
  wasm-tools component wit "${DIST}/tpm.component.wasm"
  echo ""
  echo "Component: ${DIST}/tpm.component.wasm"
fi
