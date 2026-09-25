#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASI_SDK="${WASI_SDK_PATH:-${ROOT}/vendor/wasi-sdk-33}"
[[ -d "${WASI_SDK}" ]] || WASI_SDK="/opt/wasi-sdk-33"
DIST="${ROOT}/dist"
LIB="${ROOT}/build/install/lib"
INC="${ROOT}/build/install/include"
WIT="${ROOT}/../tpm-wit/wit"

[[ -d "${LIB}" ]] || { echo "Libraries not found. Run: make build" >&2; exit 1; }
command -v wit-bindgen &>/dev/null || { echo "wit-bindgen not found." >&2; exit 1; }
command -v wasm-tools &>/dev/null || { echo "wasm-tools not found." >&2; exit 1; }

ADAPTER="${ROOT}/vendor/wasi_snapshot_preview1.reactor.wasm"

mkdir -p "${DIST}"

# Download WASI preview1 adapter if not present (needed for core module → component)
if [[ ! -f "${ADAPTER}" ]]; then
  echo "==> Downloading WASI preview1 adapter..."
  curl -fsSL -o "${ADAPTER}" \
    "https://github.com/bytecodealliance/wasmtime/releases/download/v46.0.1/wasi_snapshot_preview1.reactor.wasm"
fi

# Compile flags target wasip2 for correct ABI
CFLAGS="--target=wasm32-wasip2 -O2 -fPIC -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_GETPID"

# Check for wasm-opt (binaryen) for fpcast emulation
HAS_WASM_OPT=false
if command -v wasm-opt &>/dev/null; then
  HAS_WASM_OPT=true
fi

build_world() {
  local WORLD="$1"
  local CALLBACKS_SRC="$2"
  local OUTPUT_NAME="$3"
  local GEN="${ROOT}/build/gen-${WORLD}"

  echo ""
  echo "===== Building ${WORLD} ====="

  mkdir -p "${GEN}"

  # Step 1: Generate C bindings from WIT
  echo "==> Generating WIT bindings for ${WORLD}..."
  wit-bindgen c "${WIT}" --world "${WORLD}" --out-dir "${GEN}"

  # Step 2: Compile shim + callbacks/storage
  local WORLD_SLUG="${WORLD//-/_}"
  local WORLD_DEFINES="-DWORLD_HEADER=\"${WORLD_SLUG}.h\" -DWORLD_PREFIX=${WORLD_SLUG}"

  echo "==> Compiling shim..."
  "${WASI_SDK}/bin/clang" ${CFLAGS} ${WORLD_DEFINES} \
    -I"${INC}" -I"${GEN}" \
    -c "${ROOT}/src/shim.c" -o "${GEN}/shim.o"

  "${WASI_SDK}/bin/clang" ${CFLAGS} ${WORLD_DEFINES} \
    -I"${INC}" -I"${GEN}" \
    -c "${CALLBACKS_SRC}" -o "${GEN}/callbacks.o"

  # Compile generated bindings
  for c in "${GEN}"/*.c; do
    [[ -f "${c}" ]] || continue
    obj="${c%.c}.o"
    [[ -f "${obj}" ]] && continue
    "${WASI_SDK}/bin/clang" ${CFLAGS} -I"${GEN}" -c "${c}" -o "${obj}"
  done

  # Step 3: Link into core WASM module (wasip1 target = core module, not component)
  echo "==> Linking core module..."
  OBJ_FILES=()
  for o in "${GEN}"/*.o; do
    [[ -f "${o}" ]] && OBJ_FILES+=("${o}")
  done

  "${WASI_SDK}/bin/clang" --target=wasm32-wasip1 -mexec-model=reactor \
    -Wl,--no-entry \
    -Wl,--export-all \
    "${OBJ_FILES[@]}" \
    -Wl,--whole-archive "${LIB}/libtpms.a" -Wl,--no-whole-archive \
    "${LIB}/libssl.a" "${LIB}/libcrypto.a" \
    -lwasi-emulated-signal -lwasi-emulated-process-clocks \
    -lwasi-emulated-mman -lwasi-emulated-getpid \
    -o "${GEN}/core.wasm"

  # Step 4: Apply fpcast emulation (fixes OpenSSL indirect call type mismatches)
  if ${HAS_WASM_OPT}; then
    echo "==> Applying function pointer cast emulation..."
    wasm-opt --fpcast-emu "${GEN}/core.wasm" -o "${GEN}/core-fpcast.wasm"
    CORE="${GEN}/core-fpcast.wasm"
  else
    echo "WARN: wasm-opt not found, skipping fpcast emulation"
    CORE="${GEN}/core.wasm"
  fi

  # Step 5: Embed WIT and create component
  echo "==> Creating component ${OUTPUT_NAME}..."
  wasm-tools component embed "${WIT}" --world "${WORLD}" \
    "${CORE}" -o "${GEN}/embedded.wasm"

  wasm-tools component new "${GEN}/embedded.wasm" \
    --adapt "wasi_snapshot_preview1=${ADAPTER}" \
    -o "${DIST}/${OUTPUT_NAME}"

  # Step 6: Verify
  echo "==> Verifying ${OUTPUT_NAME}..."
  wasm-tools component wit "${DIST}/${OUTPUT_NAME}" | head -20
  echo "..."

  echo "==> Done: ${DIST}/${OUTPUT_NAME}"
}

# Build software-tpm (imports storage + io from host)
build_world "software-tpm" "${ROOT}/src/callbacks.c" "tpm.component.wasm"

# Build ephemeral-tpm (self-contained, in-memory state)
build_world "ephemeral-tpm" "${ROOT}/src/ephemeral_storage.c" "tpm-ephemeral.component.wasm"

echo ""
echo "All components built:"
ls -lh "${DIST}"/*.wasm
