# litert-wasm — wasi-sdk toolchain wrapper.
#
# Thin shim over wasi-sdk's shipped wasm32-wasip2 toolchain file
# (`share/cmake/wasi-sdk-p2.cmake`). Adds LiteRT/TFLite-specific
# compile/link flags on top.
#
# Usage from cmake configure:
#   cmake -S "$LITERT_SRC/tflite/c" \
#         -DCMAKE_TOOLCHAIN_FILE=$LITERT_WASM/cmake/wasi-sdk-toolchain.cmake \
#         -DWASI_SDK_PREFIX=$HOME/wasi-sdk \
#         ...
#
# The wrapper defaults `WASI_SDK_PREFIX` to $HOME/wasi-sdk if not set;
# override with `-DWASI_SDK_PREFIX=/opt/wasi-sdk`.
#
# Mirrors ~/git/executorch-wasm/cmake/wasi-sdk-toolchain.cmake in shape.

if(NOT DEFINED WASI_SDK_PREFIX)
  if(DEFINED ENV{WASI_SDK_PREFIX})
    set(WASI_SDK_PREFIX "$ENV{WASI_SDK_PREFIX}")
  else()
    set(WASI_SDK_PREFIX "$ENV{HOME}/wasi-sdk")
  endif()
endif()

if(NOT EXISTS "${WASI_SDK_PREFIX}/share/cmake/wasi-sdk-p2.cmake")
  message(FATAL_ERROR
    "wasi-sdk toolchain file not found at "
    "${WASI_SDK_PREFIX}/share/cmake/wasi-sdk-p2.cmake. "
    "Install wasi-sdk 33+ and pass -DWASI_SDK_PREFIX=<path>.")
endif()

# Delegate compiler/ar/ranlib/target-triple selection to wasi-sdk. This
# sets CMAKE_SYSTEM_NAME=WASI, CMAKE_SYSTEM_PROCESSOR=wasm32, and the
# --target=wasm32-wasip2 triple on all C/C++/ASM invocations.
include("${WASI_SDK_PREFIX}/share/cmake/wasi-sdk-p2.cmake")

# --- LiteRT-specific additions ------------------------------------------
#
# wasi-libc does not ship a real sys/mman.h — the header exists but
# `#error`s unless `_WASI_EMULATED_MMAN` is defined at compile time (and
# `-lwasi-emulated-mman` is linked). TFLite's file-backed mmap allocator
# (`compiler/mlir/lite/mmap_allocation.cc`) reaches for `<sys/mman.h>`.
# We can either (a) force the emulation on globally, or (b) turn
# `TFLITE_ENABLE_MMAP=OFF` at the CMake layer so `mmap_allocation.cc`
# is filtered out of the tensorflow-lite source list in favor of
# `mmap_allocation_disabled.cc`. We prefer (b) — no emulation cost,
# no runtime confusion about what mmap actually does under wasi.
#
# If a future consumer needs mmap semantics (e.g. zero-copy weights
# from a pre-mapped file), flip `LITERT_WASI_EMULATE_MMAN=ON` at
# configure time. That injects `-D_WASI_EMULATED_MMAN` at cmake-probe
# time (so `check_include_file(sys/mman.h)` succeeds) and
# `-lwasi-emulated-mman` at link time.
if(LITERT_WASI_EMULATE_MMAN OR "$ENV{LITERT_WASI_EMULATE_MMAN}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_MMAN")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_MMAN")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-mman")
endif()

# wasi-libc's <signal.h> is header-only unless `_WASI_EMULATED_SIGNAL`
# is defined + `-lwasi-emulated-signal` linked. Enable if a TU reaches
# for signals; the base TFLite build should not need it.
if(LITERT_WASI_EMULATE_SIGNAL OR "$ENV{LITERT_WASI_EMULATE_SIGNAL}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_SIGNAL")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_SIGNAL")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-signal")
endif()

# wasi-libc lacks `getpid()` unless emulation is on. TFLite's
# `logging.cc` uses `getpid()` in some paths.
if(LITERT_WASI_EMULATE_GETPID OR "$ENV{LITERT_WASI_EMULATE_GETPID}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_GETPID")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_GETPID")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-getpid")
endif()

# wasi-libc lacks process-clock support unless emulation is on.
# TFLite calls `clock_gettime(CLOCK_PROCESS_CPUTIME_ID, ...)` in its
# profiler. Enabling here for defense; disable-and-see-what-breaks is
# the alternative.
if(LITERT_WASI_EMULATE_PROCESS_CLOCKS OR "$ENV{LITERT_WASI_EMULATE_PROCESS_CLOCKS}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_PROCESS_CLOCKS")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_PROCESS_CLOCKS")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-process-clocks")
endif()

# LiteRT's XNNPACK-lane weight-cache file-mapping path uses mmap(MAP_SHARED,
# file_fd) on non-Windows targets. wasi-libc's <sys/mman.h> #error's out
# without _WASI_EMULATED_MMAN and the emulation shim can't back MAP_SHARED
# file mappings. LiteRT ships XNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG as an
# escape hatch that routes those paths through new[]/delete[]/Read; adding
# it as a compile-define here (plus patch 0009 gating the top-of-file
# <sys/mman.h> include on the same macro) makes mmap_handle.cc + related
# TUs compile clean under wasi-sdk. Costs a runtime warning about degraded
# perf, which is expected -- the weight cache is a perf feature off by
# default in this build. Set only when the wasi build enables XNNPACK.
if(LITERT_XNNPACK_NO_FILE_MAPPING OR "$ENV{LITERT_XNNPACK_NO_FILE_MAPPING}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG")
endif()

# wasi-sdk's default wasm32-wasip2 sysroot ships the "noeh" (no
# exceptions) libc++ implicitly — the shipped libc++.a does not export
# __cxa_throw / __cxa_allocate_exception. TFLite compiles cleanly under
# -fno-exceptions (it does not throw), but the default clang++ posture
# is with exceptions on, so throw-emitting stdlib paths (e.g. std::vector
# growth calling std::__throw_length_error) survive to link time and
# fail with "undefined symbol: __cxa_throw". Force -fno-exceptions /
# -fno-rtti globally to match the shipped sysroot. Matches the
# executorch peer's discipline.
string(APPEND CMAKE_CXX_FLAGS_INIT " -fno-exceptions -fno-rtti")

# Options for downstream introspection; the actual flag injection is
# above via *_INIT so that check_include_file / try_compile probes see
# the defines.
option(LITERT_WASI_EMULATE_MMAN
  "Add -D_WASI_EMULATED_MMAN / -lwasi-emulated-mman for TFLite mmap_allocation.cc."
  OFF)
option(LITERT_WASI_EMULATE_SIGNAL
  "Add -D_WASI_EMULATED_SIGNAL / -lwasi-emulated-signal for TUs that touch <signal.h>."
  OFF)
option(LITERT_WASI_EMULATE_GETPID
  "Add -D_WASI_EMULATED_GETPID / -lwasi-emulated-getpid for TUs that call getpid()."
  OFF)
option(LITERT_WASI_EMULATE_PROCESS_CLOCKS
  "Add -D_WASI_EMULATED_PROCESS_CLOCKS / -lwasi-emulated-process-clocks for clock_gettime(CLOCK_PROCESS_CPUTIME_ID)."
  OFF)
option(LITERT_XNNPACK_NO_FILE_MAPPING
  "Add -DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG to route mmap_handle.cc's file-mapping path through the new[]/delete[]/Read fallback. Required under wasi-sdk when TFLITE_ENABLE_XNNPACK=ON."
  OFF)

# Silence deprecation warnings from vendored deps (older
# cmake_minimum_required).
set(CMAKE_WARN_DEPRECATED OFF CACHE BOOL "" FORCE)
