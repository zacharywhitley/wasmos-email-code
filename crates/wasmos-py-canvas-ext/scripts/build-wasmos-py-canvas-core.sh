#!/usr/bin/env bash
# Build wasmos-py-canvas-core.wasm — minimal CPython 3.14 wasip2
# component with `_wasmos_canvas_cap` statically linked. Pattern-A.
#
# Mirrors `crates/wasmos-py-sqlite-ext/scripts/build-wasmos-py-sqlite-
# core.sh`; see [[sapera-wasmos-sqlite-integration]] for the recipe
# rationale. Only unresolved component-model imports:
#   * browser:canvas-min/canvas@0.1.0
# resolved at instantiate time by `wasmos-canvas-recorder`.

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CAP_DIR="$(cd "$HERE/../cap" && pwd)"
OUT_DIR="${WASMOS_PY_CANVAS_CORE_OUT:-$HERE/../target/py-canvas-core}"

SAPERA_ROOT="${SAPERA_ROOT:-$HOME/git/sapera}"
WASI_SDK="$SAPERA_ROOT/deps/wasi-sdk-33.0-arm64-macos"
CLANG="$WASI_SDK/bin/clang"
SYSROOT="$WASI_SDK/share/wasi-sysroot"
HOST_TRIPLE="wasm32-wasip2"
EH="$SYSROOT/lib/$HOST_TRIPLE/eh"

CPYTHON_DIR="$SAPERA_ROOT/deps/cpython-3.14"
CROSS="$CPYTHON_DIR/cross-build/$HOST_TRIPLE"
LIBPY="$CROSS/libpython3.14.a"
GETPATH_O="$CROSS/Modules/getpath.o"

HACL_DIR="$CROSS/Modules/_hacl"
HACL_LIBS=(
    "$HACL_DIR/libHacl_Hash_BLAKE2.a"
    "$HACL_DIR/libHacl_Hash_MD5.a"
    "$HACL_DIR/libHacl_Hash_SHA1.a"
    "$HACL_DIR/libHacl_Hash_SHA2.a"
    "$HACL_DIR/libHacl_Hash_SHA3.a"
    "$HACL_DIR/libHacl_HMAC.a"
)
LIBMPDEC_A="$CROSS/Modules/_decimal/libmpdec/libmpdec.a"
LIBEXPAT_A="$CROSS/Modules/expat/libexpat.a"
LIBZ_A="$SYSROOT/lib/$HOST_TRIPLE/libz.a"

WORK_DIR="$OUT_DIR/work"
OUT="$OUT_DIR/wasmos-py-canvas-core.wasm"

echo "== wasmos-py-canvas-core =="
echo "  libpython: $LIBPY"
echo "  cap dir  : $CAP_DIR"
echo "  out      : $OUT"

for f in "$CLANG" "$LIBPY" "$GETPATH_O" "$LIBMPDEC_A" "$LIBEXPAT_A" "$LIBZ_A" "${HACL_LIBS[@]}"; do
    [ -f "$f" ] || { echo "ERROR: $f not found — run 'make build' in Sapera." >&2; exit 1; }
done
command -v wasm-tools >/dev/null || { echo "ERROR: wasm-tools not on PATH" >&2; exit 1; }

rm -rf "$WORK_DIR"; mkdir -p "$WORK_DIR" "$OUT_DIR"

cat > "$WORK_DIR/config_min.c" <<'CONFIG_C'
/* wasmos-py-canvas-core: minimal _PyImport_Inittab + _wasmos_canvas_cap.
 * Mirrors wasmos-py-sqlite-core's config_min.c; swap the SQLite cap
 * for the Canvas cap. */
#include "Python.h"
#ifdef __cplusplus
extern "C" {
#endif

extern PyObject* PyInit_array(void);
extern PyObject* PyInit_math(void);
extern PyObject* PyInit_cmath(void);
extern PyObject* PyInit_atexit(void);
extern PyObject* PyInit_faulthandler(void);
extern PyObject* PyInit_posix(void);
extern PyObject* PyInit__signal(void);
extern PyObject* PyInit__tracemalloc(void);
extern PyObject* PyInit__codecs(void);
extern PyObject* PyInit__collections(void);
extern PyObject* PyInit_errno(void);
extern PyObject* PyInit__io(void);
extern PyObject* PyInit_itertools(void);
extern PyObject* PyInit__sre(void);
extern PyObject* PyInit__sysconfig(void);
extern PyObject* PyInit__thread(void);
extern PyObject* PyInit_time(void);
extern PyObject* PyInit__types(void);
extern PyObject* PyInit__typing(void);
extern PyObject* PyInit__weakref(void);
extern PyObject* PyInit__abc(void);
extern PyObject* PyInit__functools(void);
extern PyObject* PyInit__locale(void);
extern PyObject* PyInit__opcode(void);
extern PyObject* PyInit__operator(void);
extern PyObject* PyInit__stat(void);
extern PyObject* PyInit__string(void);
extern PyObject* PyInit__symtable(void);
extern PyObject* PyInit__contextvars(void);
extern PyObject* PyInit__random(void);
extern PyObject* PyInit__sha2(void);
extern PyObject* PyInit__sha3(void);
extern PyObject* PyInit__blake2(void);
extern PyObject* PyInit__md5(void);
extern PyObject* PyInit__sha1(void);
extern PyObject* PyInit__hmac(void);
extern PyObject* PyInit__struct(void);
extern PyObject* PyInit__pickle(void);
extern PyObject* PyInit_unicodedata(void);
extern PyObject* PyInit__json(void);
extern PyObject* PyInit__csv(void);
extern PyObject* PyInit__bisect(void);
extern PyObject* PyInit__heapq(void);
extern PyObject* PyInit__queue(void);
extern PyObject* PyInit__datetime(void);
extern PyObject* PyInit__zoneinfo(void);
extern PyObject* PyInit_binascii(void);
extern PyObject* PyInit__decimal(void);
extern PyObject* PyInit_pyexpat(void);
extern PyObject* PyInit__elementtree(void);
extern PyObject* _PyWarnings_Init(void);
extern PyObject* PyMarshal_Init(void);
extern PyObject* PyInit__imp(void);
extern PyObject* PyInit__ast(void);
extern PyObject* PyInit__tokenize(void);
extern PyObject* PyInit_gc(void);

extern PyObject* PyInit__wasmos_canvas_cap(void);

struct _inittab _PyImport_Inittab[] = {
    {"_abc", PyInit__abc},
    {"_ast", PyInit__ast},
    {"_bisect", PyInit__bisect},
    {"_blake2", PyInit__blake2},
    {"_codecs", PyInit__codecs},
    {"_collections", PyInit__collections},
    {"_contextvars", PyInit__contextvars},
    {"_csv", PyInit__csv},
    {"_datetime", PyInit__datetime},
    {"_decimal", PyInit__decimal},
    {"_elementtree", PyInit__elementtree},
    {"_functools", PyInit__functools},
    {"_hmac", PyInit__hmac},
    {"_heapq", PyInit__heapq},
    {"_imp", PyInit__imp},
    {"_io", PyInit__io},
    {"_json", PyInit__json},
    {"_locale", PyInit__locale},
    {"_md5", PyInit__md5},
    {"_opcode", PyInit__opcode},
    {"_operator", PyInit__operator},
    {"_pickle", PyInit__pickle},
    {"_queue", PyInit__queue},
    {"_random", PyInit__random},
    {"_sha1", PyInit__sha1},
    {"_sha2", PyInit__sha2},
    {"_sha3", PyInit__sha3},
    {"_signal", PyInit__signal},
    {"_sre", PyInit__sre},
    {"_stat", PyInit__stat},
    {"_string", PyInit__string},
    {"_struct", PyInit__struct},
    {"_symtable", PyInit__symtable},
    {"_sysconfig", PyInit__sysconfig},
    {"_thread", PyInit__thread},
    {"_tokenize", PyInit__tokenize},
    {"_tracemalloc", PyInit__tracemalloc},
    {"_types", PyInit__types},
    {"_typing", PyInit__typing},
    {"_wasmos_canvas_cap", PyInit__wasmos_canvas_cap},
    {"_weakref", PyInit__weakref},
    {"_zoneinfo", PyInit__zoneinfo},
    {"array", PyInit_array},
    {"atexit", PyInit_atexit},
    {"binascii", PyInit_binascii},
    {"cmath", PyInit_cmath},
    {"errno", PyInit_errno},
    {"faulthandler", PyInit_faulthandler},
    {"gc", PyInit_gc},
    {"itertools", PyInit_itertools},
    {"marshal", (PyObject* (*)(void)) PyMarshal_Init},
    {"math", PyInit_math},
    {"posix", PyInit_posix},
    {"pyexpat", PyInit_pyexpat},
    {"time", PyInit_time},
    {"unicodedata", PyInit_unicodedata},
    {"_warnings", (PyObject* (*)(void)) _PyWarnings_Init},
    {0, 0}
};

#ifdef __cplusplus
}
#endif
CONFIG_C

cat > "$WORK_DIR/main.c" <<'MAIN_C'
#include "Python.h"
int main(int argc, char **argv) { return Py_BytesMain(argc, argv); }
MAIN_C

INCLUDES=(
    "-I$CPYTHON_DIR/Include"
    "-I$CPYTHON_DIR/Include/internal"
    "-I$CROSS"
    "-I$CAP_DIR"
)
CFLAGS=(
    --target="$HOST_TRIPLE"
    -O2 -fwasm-exceptions -DPy_BUILD_CORE
    "${INCLUDES[@]}"
)

echo "== 1. compile main + config_min =="
"$CLANG" "${CFLAGS[@]}" -c "$WORK_DIR/main.c"       -o "$WORK_DIR/main.o"
"$CLANG" "${CFLAGS[@]}" -c "$WORK_DIR/config_min.c" -o "$WORK_DIR/config_min.o"

echo "== 2. compile _wasmos_canvas_cap =="
"$CLANG" "${CFLAGS[@]}" \
    -c "$CAP_DIR/_wasmos_canvas_capmodule.c" \
    -o "$WORK_DIR/_wasmos_canvas_capmodule.o"
"$CLANG" "${CFLAGS[@]}" \
    -c "$CAP_DIR/gen/wasmos_canvas_cap_import.c" \
    -o "$WORK_DIR/wasmos_canvas_cap_import.o"

echo "== 2b. compile stdlib zlib (Sapera-core recipe) =="
STDLIB_EXT_CFLAGS=(
    "${CFLAGS[@]}"
    -DPy_BUILD_CORE_BUILTIN
    "-I$CPYTHON_DIR/Modules"
)
"$CLANG" "${STDLIB_EXT_CFLAGS[@]}" \
    -c "$CPYTHON_DIR/Modules/zlibmodule.c" \
    -o "$WORK_DIR/zlibmodule.o"

echo "== 3. link =="
"$CLANG" \
    --target="$HOST_TRIPLE" \
    -mexec-model=command \
    -O2 -fwasm-exceptions \
    -z stack-size=16777216 -Wl,--stack-first \
    -Wl,--initial-memory=67108864 \
    -Wl,--allow-multiple-definition \
    -o "$OUT" \
    "$WORK_DIR/main.o" "$WORK_DIR/config_min.o" \
    "$WORK_DIR/_wasmos_canvas_capmodule.o" \
    "$WORK_DIR/wasmos_canvas_cap_import.o" \
    "$CAP_DIR/gen/wasmos_canvas_cap_import_component_type.o" \
    "$WORK_DIR/zlibmodule.o" \
    "$GETPATH_O" \
    "$LIBPY" \
    "${HACL_LIBS[@]}" \
    "$LIBMPDEC_A" "$LIBEXPAT_A" "$LIBZ_A" \
    -ldl -lwasi-emulated-signal -lwasi-emulated-getpid \
    -lwasi-emulated-process-clocks -lpthread \
    -lm \
    -L"$EH" -lc++ -lc++abi -lunwind

echo "== 4. strip =="
wasm-tools strip --all "$OUT" -o "${OUT}.stripped" && mv "${OUT}.stripped" "$OUT"

echo "== 5. report =="
wasm-tools validate "$OUT" && echo "  component valid"
echo "  imports:"
wasm-tools component wit "$OUT" 2>/dev/null | grep -E "^\s+import" | sed 's/^/    /' | head -30 || true
ls -lh "$OUT" | awk '{print "  size: "$5"  "$9}'
echo
echo "OK -> $OUT"
