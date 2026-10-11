# litert-wasm — wasi-sdk toolchain wrapper (threaded variant)
#
# Sibling of cmake/wasi-sdk-toolchain.cmake. Targets `wasm32-wasip1-threads`
# so pthreadpool + XNNPACK can use real pthreads via wasi-libc-pthread;
# wasmtime runs the resulting module with `-S threads` (WASI-threads /
# wasi-thread-spawn imports).
#
# Rationale for wasm32-wasip1-threads over wasm32-wasip2-threads:
#   wasi-sdk 33 ships `wasm32-wasip1-threads` sysroot + libpthread.a but
#   NOT `wasm32-wasip2-threads` — the p2-threads variant is not present
#   under share/wasi-sysroot/lib/. The only shipped cmake toolchain files
#   are wasi-sdk-{p1,p2,p3,pthread}.cmake; `wasi-sdk-pthread.cmake`
#   targets the deprecated `wasm32-wasi-threads` triple. Match the
#   executorch peer: use `wasm32-wasip1-threads` directly for the newer
#   non-deprecated triple + full pthread ABI.
#
# Usage from cmake configure:
#   cmake -S "$LITERT_SRC/tflite/c" \
#         -DCMAKE_TOOLCHAIN_FILE=$LITERT_WASM/cmake/wasi-sdk-toolchain-threads.cmake \
#         -DWASI_SDK_PREFIX=$HOME/wasi-sdk \
#         ...
#
# The wrapper defaults `WASI_SDK_PREFIX` to $HOME/wasi-sdk if not set;
# override with `-DWASI_SDK_PREFIX=/opt/wasi-sdk`.
#
# Mirrors ~/git/executorch-wasm/cmake/wasi-sdk-toolchain-threads.cmake in
# shape.

if(NOT DEFINED WASI_SDK_PREFIX)
  if(DEFINED ENV{WASI_SDK_PREFIX})
    set(WASI_SDK_PREFIX "$ENV{WASI_SDK_PREFIX}")
  else()
    set(WASI_SDK_PREFIX "$ENV{HOME}/wasi-sdk")
  endif()
endif()

if(NOT EXISTS "${WASI_SDK_PREFIX}/bin/clang")
  message(FATAL_ERROR
    "wasi-sdk clang not found at ${WASI_SDK_PREFIX}/bin/clang. "
    "Install wasi-sdk 33+ and pass -DWASI_SDK_PREFIX=<path>.")
endif()
if(NOT EXISTS "${WASI_SDK_PREFIX}/share/wasi-sysroot/lib/wasm32-wasip1-threads/libpthread.a")
  message(FATAL_ERROR
    "wasi-sdk sysroot lacks wasm32-wasip1-threads/libpthread.a at "
    "${WASI_SDK_PREFIX}/share/wasi-sysroot/. This wasi-sdk build does not "
    "ship the pthreads sysroot; use cmake/wasi-sdk-toolchain.cmake for a "
    "single-threaded build.")
endif()

# We do NOT include wasi-sdk's shipped wasi-sdk-pthread.cmake because it
# hardcodes the deprecated `wasm32-wasi-threads` triple. Set the modern
# preferred triple + flag set here directly.

set(CMAKE_SYSTEM_NAME WASI)
set(CMAKE_SYSTEM_VERSION 1)
set(CMAKE_SYSTEM_PROCESSOR wasm32)
set(triple wasm32-wasip1-threads)

if(WIN32)
  set(WASI_HOST_EXE_SUFFIX ".exe")
else()
  set(WASI_HOST_EXE_SUFFIX "")
endif()

set(CMAKE_C_COMPILER   "${WASI_SDK_PREFIX}/bin/clang${WASI_HOST_EXE_SUFFIX}")
set(CMAKE_CXX_COMPILER "${WASI_SDK_PREFIX}/bin/clang++${WASI_HOST_EXE_SUFFIX}")
set(CMAKE_ASM_COMPILER "${WASI_SDK_PREFIX}/bin/clang${WASI_HOST_EXE_SUFFIX}")
set(CMAKE_AR     "${WASI_SDK_PREFIX}/bin/llvm-ar${WASI_HOST_EXE_SUFFIX}")
set(CMAKE_RANLIB "${WASI_SDK_PREFIX}/bin/llvm-ranlib${WASI_HOST_EXE_SUFFIX}")
set(CMAKE_C_COMPILER_TARGET   ${triple})
set(CMAKE_CXX_COMPILER_TARGET ${triple})
set(CMAKE_ASM_COMPILER_TARGET ${triple})

# `-pthread` on wasi-sdk clang driver adds:
#   * target features +atomics +bulk-memory +mutable-globals +sign-ext
#   * --shared-memory (wasm-ld)
#   * -lpthread (auto-appended)
# and switches the sysroot search paths to wasm32-wasip1-threads/.
# We inject via *_INIT so try_compile / check_include_file probes see
# the same flags (they don't inherit add_compile_options).
string(APPEND CMAKE_C_FLAGS_INIT   " -pthread")
string(APPEND CMAKE_CXX_FLAGS_INIT " -pthread")
string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -pthread")

# Don't look in the sysroot for executables to run during the build
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
# Only look in the sysroot (not in the host paths) for the rest
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)

# --- LiteRT-specific additions (mirror wasi-sdk-toolchain.cmake) --------
#
# See cmake/wasi-sdk-toolchain.cmake for the rationale of each emulation
# gate. The threaded toolchain accepts the same set for interface parity.

if(LITERT_WASI_EMULATE_MMAN OR "$ENV{LITERT_WASI_EMULATE_MMAN}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_MMAN")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_MMAN")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-mman")
endif()

if(LITERT_WASI_EMULATE_SIGNAL OR "$ENV{LITERT_WASI_EMULATE_SIGNAL}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_SIGNAL")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_SIGNAL")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-signal")
endif()

if(LITERT_WASI_EMULATE_GETPID OR "$ENV{LITERT_WASI_EMULATE_GETPID}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_GETPID")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_GETPID")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-getpid")
endif()

if(LITERT_WASI_EMULATE_PROCESS_CLOCKS OR "$ENV{LITERT_WASI_EMULATE_PROCESS_CLOCKS}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -D_WASI_EMULATED_PROCESS_CLOCKS")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -D_WASI_EMULATED_PROCESS_CLOCKS")
  string(APPEND CMAKE_EXE_LINKER_FLAGS_INIT " -lwasi-emulated-process-clocks")
endif()

if(LITERT_XNNPACK_NO_FILE_MAPPING OR "$ENV{LITERT_XNNPACK_NO_FILE_MAPPING}" STREQUAL "ON")
  string(APPEND CMAKE_C_FLAGS_INIT   " -DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG")
  string(APPEND CMAKE_CXX_FLAGS_INIT " -DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG")
endif()

# wasi-sdk's wasm32-wasip1-threads sysroot also ships the "noeh" libc++
# under lib/wasm32-wasip1-threads/noeh — same posture as p2. Force
# -fno-exceptions / -fno-rtti globally to match.
string(APPEND CMAKE_CXX_FLAGS_INIT " -fno-exceptions -fno-rtti")

# Advertise to downstream cmake code that we're the wasi-threads variant.
# Consumers (pthreadpool CMakeLists via patch 0010) test this to fork the
# source-list selection between the shim path and the real pthreads path.
set(LITERT_WASM_WASI_THREADS ON CACHE BOOL
  "wasi-sdk pthreads toolchain: pthreadpool uses real pthreads impl" FORCE)
set(PTHREADPOOL_WASI_THREADS ON CACHE BOOL
  "Enable real pthreads impl in pthreadpool under wasi-sdk-p1-threads" FORCE)

# Options for downstream introspection; actual injection is above via
# *_INIT so that check_include_file / try_compile probes see the defines.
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

set(CMAKE_WARN_DEPRECATED OFF CACHE BOOL "" FORCE)
