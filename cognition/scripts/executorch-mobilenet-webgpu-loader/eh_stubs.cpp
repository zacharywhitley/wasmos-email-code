// Abort-stubs for the C++ exception ABI symbols the WebGPU backend TUs
// emit under -fexceptions on wasi-sdk-p2. Peer's
// ~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/eh_stubs.cpp
// silent-aborts; this variant enhances the abort with diagnostics
// (type_info name + std::exception::what() extraction) so a throw
// deep in ExecuTorch's WebGPU backend surfaces its message before
// the wasm trap propagates.
//
// Rationale for abort-stubs at all: wasi-sdk-33 ships noeh (default)
// + eh under wasm32-wasip2, but neither is directly usable for a
// mixed build where executorch_core is -fno-exceptions and
// webgpu_backend is -fexceptions. The webgpu_backend TUs stay
// -fexceptions to preserve upstream's landing pads; the abort-stubs
// make link-time symbol-resolution work while runtime throws simply
// abort (matches ExecuTorch's own -fno-exceptions discipline). The
// diagnostic layer here bridges the gap between "opaque wasm
// unreachable" and "meaningful upstream bug report".

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>

// Portable type_info shape — libc++ / libcxxabi lay `_ZTS<name>` at
// the front of the type_info record. Reading the first pointer field
// gets us the mangled type name string, which is enough to say WHICH
// exception fired (e.g. `St13runtime_error`). Not perfect (we don't
// try to demangle), but distinguishes `std::runtime_error` from
// `std::bad_alloc` from a custom `torch::executor::Error*` etc.
namespace {
const char* type_info_name(void* tinfo) {
  if (!tinfo) return "(null)";
  const char* const* p = reinterpret_cast<const char* const*>(tinfo);
  return p[1] ? p[1] : "(unnamed)";
}
}

extern "C" {

[[noreturn]] void __cxa_throw(void* thrown, void* tinfo, void (*/*dtor*/)(void*)) {
  const char* tname = type_info_name(tinfo);
  std::fprintf(stderr, "[EH] __cxa_throw type=%s ptr=%p\n", tname, thrown);
  // Best-effort what() extraction: any type derived from std::exception
  // exposes a virtual what(). Cast blindly — the vtable dispatches
  // through the throw-time dynamic type, so this works for
  // runtime_error / logic_error / bad_alloc / any custom subclass.
  // We don't need RTTI-driven dynamic_cast because __cxa_throw only
  // fires with a concrete object at `thrown`.
  if (thrown && tname && (std::strstr(tname, "exception") || std::strstr(tname, "error") || std::strstr(tname, "bad_"))) {
    auto* e = static_cast<std::exception*>(thrown);
    std::fprintf(stderr, "[EH] what()=\"%s\"\n", e->what());
  }
  std::fflush(stderr);
  std::abort();
}

// Return real memory so the caller can construct the exception object
// into it — that way `__cxa_throw` fires next with a live `tinfo` and
// we can print WHICH type was thrown. `abort` still happens in
// `__cxa_throw`, so we never actually unwind or leak.
void* __cxa_allocate_exception(unsigned long size) {
  std::fprintf(stderr, "[EH] __cxa_allocate_exception size=%lu (returning malloc; throw diagnostic will follow)\n", size);
  std::fflush(stderr);
  return std::malloc(size ? size : 1);
}

void __cxa_free_exception(void* /*p*/) {}

[[noreturn]] void* __cxa_begin_catch(void* /*exc*/) {
  std::abort();
}

void __cxa_end_catch() {}

[[noreturn]] void __cxa_rethrow() {
  std::abort();
}

[[noreturn]] void __cxa_call_unexpected(void* /*exc*/) {
  std::abort();
}

[[noreturn]] void __cxa_get_exception_ptr(void* /*exc*/) {
  std::abort();
}

[[noreturn]] void _Unwind_Resume(void* /*exc*/) {
  std::abort();
}

[[noreturn]] void _Unwind_CallPersonality(void* /*p*/) {
  std::abort();
}

[[noreturn]] int __gxx_personality_v0(int /*version*/,
                                     int /*action*/,
                                     unsigned long /*class*/,
                                     void* /*exc*/,
                                     void* /*ctx*/) {
  std::abort();
}

__attribute__((used)) int __cpp_exception = 0;
__attribute__((used)) int __wasm_lpad_context = 0;

}  // extern "C"
