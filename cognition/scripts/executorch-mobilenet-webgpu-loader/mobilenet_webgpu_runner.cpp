// ExecuTorch MobileNetV2 WebGPU runner — cognition's parallel to
// ~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/runner.cpp
// (peer, READ-ONLY). Where the peer smoke runner exercises a
// four-element add-mul .pte to gate the WebGPU wire-up, this driver
// runs a real MobileNetV2 forward pass against
// `mobilenet_v2_webgpu.pte`, reads the standard 150528-float NCHW
// input fixture, and prints the argmax + argmax value so the bench
// harness can gold-verify against the CPU-lane baseline.
//
// Success line (stdout):
//
//   EXECUTORCH_OUT: argmax=<i> argmax_value=<f> samples=1000
//
// Args:
//   argv[1] — dir containing mobilenet_v2_webgpu.pte + mobilenet_v2_sample.bin
//             (defaults to "/models" so the WASI preopen matches the
//             adopt-mode driver's fsProvider mount point).
//
// ## Why BufferDataLoader instead of the default File/Mmap loader
//
// The default `Module(path)` uses `FileDataLoader` (or `MmapDataLoader`
// under LoadMode::Mmap), both of which issue positional reads (pread
// with non-zero offsets). Under wasmos-browser adopt-mode, WASI
// filesystem calls route through wasi-rs's `wasi-p2-filesystem-cm`
// shim, which as of 2026-08-16 only supports `read-via-stream(offset=0)`
// — non-zero offsets return `ErrorCode::Invalid`. Peer's smoke runner
// (~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/runner.cpp)
// hits this bug at 1200 bytes into the flatbuffer schema; MobileNetV2's
// 14 MB .pte would hit it too. Sidestep: read the entire .pte with
// sequential fread (which the shim handles fine, one forward-only
// stream from offset=0), keep the bytes alive on the heap, and hand
// them to ExecuTorch via `BufferDataLoader`. Zero positional reads.
//
// mmap/madvise EPERM stubs mirror peer's runner — wasi-emulated-mman
// exports mmap/munmap/mprotect but not mlock/madvise; some LoadMode
// arms reference the latter even when they aren't reached at runtime.
//
// ## Diagnosis trail (2026-08-25)
//
// Initial failure: opaque `RuntimeError: unreachable` from wasmcm
// dispatch with no guest stderr, kernel-lambda function names from
// the raw runner.wasm misled the read (post-transpile indices differ).
//
// Bisected with `[EX]`/`[EX/slurp]` fprintf checkpoints. Two distinct
// blockers surfaced:
//
// 1. **stat() traps in the wasi-p2-filesystem shim.** First WASI fs
//    call in slurp() hits an unreachable inside the composed pipeline.
//    Workaround kept in this file: skip stat, discover file size via
//    fseek(SEEK_END) + ftell + rewind. This is the "fs-open fd
//    translation gap" documented for Option E Phase 2 (see memory /
//    docs/ort-webgpu-perf-disparity-2026-08.md era notes). Reported
//    up: wasi-p2-filesystem-cm shim in wasmos-browser needs stat.
//
// 2. **ExecuTorch WebGPU backend rejects MobileNetV2 op.** After the
//    stat workaround, load succeeds up through `Module::load` but
//    `Module::load_forward` triggers `WebGPUBackend::init` → `WebGPU
//    Graph::build`, which throws `std::runtime_error("WebGPU backend:
//    unsupported op: et_vk.conv_with_clamp.default")`. et_vk. prefix
//    = ExecuTorch's Vulkan namespace; `conv_with_clamp` is the fused
//    conv+ReLU6 op MobileNetV2's inverted-residual blocks emit. No
//    forward pass is possible until upstream implements the WGSL
//    kernel. Reported up: ExecuTorch WebGPU backend op-coverage gap
//    for MobileNetV2. `eh_stubs.cpp` was enhanced to print type_info
//    name + `what()` before aborting so the message surfaces.

#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <sys/stat.h>
#include <ctime>
#include <vector>

#include <executorch/extension/data_loader/buffer_data_loader.h>
#include <executorch/extension/module/module.h>
#include <executorch/extension/tensor/tensor.h>
#include <executorch/runtime/core/error.h>
#include <executorch/runtime/core/evalue.h>
#include <executorch/runtime/platform/runtime.h>

using ::executorch::aten::ScalarType;
using ::executorch::extension::BufferDataLoader;
using ::executorch::extension::from_blob;
using ::executorch::extension::Module;
using ::executorch::runtime::Error;
using ::executorch::runtime::EValue;

extern "C" {
int mlock(const void* /*addr*/, unsigned long /*len*/) { return -1; }
int madvise(void* /*addr*/, unsigned long /*len*/, int /*advice*/) {
  return -1;
}
}

namespace {

constexpr int64_t kBatch = 1;
constexpr int64_t kChannels = 3;
constexpr int64_t kHeight = 224;
constexpr int64_t kWidth = 224;
constexpr size_t kInputElems =
    static_cast<size_t>(kBatch * kChannels * kHeight * kWidth);
constexpr size_t kInputBytes = kInputElems * sizeof(float);
constexpr int64_t kNumClasses = 1000;

int fail(const char* stage, Error err) {
  std::fprintf(stderr,
               "EXECUTORCH FAIL: %s returned executorch::Error=0x%x\n",
               stage,
               static_cast<unsigned>(err));
  return 1;
}

int fail_msg(const char* msg) {
  std::fprintf(stderr, "EXECUTORCH FAIL: %s\n", msg);
  return 1;
}

// Sequential slurp — one forward-only stream from offset=0 so the
// wasi-p2-filesystem-cm shim can service it. Pre-sizes the buffer via
// fstat so there is exactly ONE allocation (a growing std::vector's
// doubling-realloc would peak at 2× file size — 28 MB for MobileNetV2
// — and trip wasm memory OOB with the default posture).
std::vector<uint8_t> slurp(const std::string& path) {
  // Historically used `::stat(path)` to size the buffer, but 2026-09-11
  // aggregator trace shows the composed pipeline trapping deep in
  // wasi:filesystem/stat-at when the shim's stat-at dispatch hits an
  // unreachable branch (memory [[wasi_p2_filesystem_stat_at_gap]] —
  // still open peer-side after the wasi-rs source fix, pending peer
  // dist rebuild across the wit @0.2.3 → @0.2.6 migration). The sibling
  // TVM webgpu test never uses stat; it sizes via a compile-time
  // constant. For our variable-size .pte, use the fopen + fseek + ftell
  // pattern instead — those go through wasi:filesystem/types.seek and
  // .tell which ARE implemented in the current shim.
  FILE* f = std::fopen(path.c_str(), "rb");
  if (!f) {
    std::fprintf(stderr, "EXECUTORCH FAIL: open %s: %s\n", path.c_str(), std::strerror(errno));
    std::exit(1);
  }
  if (std::fseek(f, 0, SEEK_END) != 0) {
    std::fprintf(stderr, "EXECUTORCH FAIL: fseek end %s: %s\n", path.c_str(), std::strerror(errno));
    std::fclose(f);
    std::exit(1);
  }
  long tell = std::ftell(f);
  if (tell < 0) {
    std::fprintf(stderr, "EXECUTORCH FAIL: ftell %s: %s\n", path.c_str(), std::strerror(errno));
    std::fclose(f);
    std::exit(1);
  }
  std::rewind(f);
  size_t total = static_cast<size_t>(tell);
  std::vector<uint8_t> buf(total);
  size_t off = 0;
  while (off < total) {
    size_t got = std::fread(buf.data() + off, 1, total - off, f);
    if (got == 0) break;
    off += got;
  }
  std::fclose(f);
  if (off != total) {
    std::fprintf(stderr,
                 "EXECUTORCH FAIL: short read %zu of %zu from %s\n",
                 off, total, path.c_str());
    std::exit(1);
  }
  return buf;
}

}  // namespace

int main(int argc, char** argv) {
  std::fprintf(stderr, "[EX] cp0: main entered\n"); std::fflush(stderr);
  ::executorch::runtime::runtime_init();
  std::fprintf(stderr, "[EX] cp1: runtime_init done\n"); std::fflush(stderr);

  std::string dir = (argc >= 2) ? argv[1] : "/models";
  std::string pte_path = dir + "/mobilenet_v2_webgpu.pte";
  std::string input_path = dir + "/mobilenet_v2_sample.bin";
  std::fprintf(stderr, "[EX] cp2: paths dir=%s\n", dir.c_str()); std::fflush(stderr);

  // Load .pte fully into memory via sequential fread (see file header).
  auto pte_bytes = slurp(pte_path);
  if (pte_bytes.empty()) {
    return fail_msg("empty .pte after slurp");
  }
  std::fprintf(stderr,
               "[executorch_mobilenet_webgpu_runner] slurped %zu bytes from %s\n",
               pte_bytes.size(),
               pte_path.c_str());

  // Read the input fixture (much smaller, exact-sized).
  std::vector<float> input(kInputElems);
  {
    FILE* f = std::fopen(input_path.c_str(), "rb");
    if (!f) {
      std::fprintf(stderr,
                   "EXECUTORCH FAIL: open %s: %s\n",
                   input_path.c_str(),
                   std::strerror(errno));
      return 1;
    }
    size_t read = std::fread(input.data(), 1, kInputBytes, f);
    std::fclose(f);
    if (read != kInputBytes) {
      std::fprintf(stderr,
                   "EXECUTORCH FAIL: read %zu of %zu bytes from %s\n",
                   read, kInputBytes, input_path.c_str());
      return 1;
    }
  }

  std::fprintf(stderr, "[EX] cp3: about to make loader\n"); std::fflush(stderr);
  auto loader =
      std::make_unique<BufferDataLoader>(pte_bytes.data(), pte_bytes.size());
  std::fprintf(stderr, "[EX] cp4: loader constructed\n"); std::fflush(stderr);
  Module module(std::move(loader));
  std::fprintf(stderr, "[EX] cp5: Module constructed\n"); std::fflush(stderr);

  if (auto err = module.load(); err != Error::Ok) {
    return fail("Module::load", err);
  }
  std::fprintf(stderr, "[EX] cp6: Module::load done\n"); std::fflush(stderr);
  if (auto err = module.load_forward(); err != Error::Ok) {
    return fail("Module::load_forward", err);
  }
  std::fprintf(stderr, "[EX] cp7: load_forward done\n"); std::fflush(stderr);

  auto tensor = from_blob(input.data(),
                          {kBatch, kChannels, kHeight, kWidth},
                          ScalarType::Float);
  std::fprintf(stderr, "[EX] cp8: input tensor built\n"); std::fflush(stderr);

  std::vector<EValue> inputs;
  inputs.emplace_back(tensor);

  // INFLECT_INNER_RUNS: loop forward N times inside one subprocess so
  // warm-vs-cold split is visible in the bench output. Iter 0 is cold
  // (WebGPU delegate init + Metal shader compile happened during load_
  // forward above; forward() may still see per-first-call setup like
  // pipeline compilation for the specific input shape). Subsequent
  // iters are warm — Metal shader cache hits, pipelines cached.
  //
  // Emits RUN: line per iteration matching the shape adopt-mode benches
  // parse (mirror of scripts/executorch-mobilenet-webgpu-loader/
  // README pattern from commit d66201d for tvm-mobilenet-webgpu-adopt).
  const char* inner_runs_env = std::getenv("INFLECT_INNER_RUNS");
  int inner_runs = inner_runs_env ? std::atoi(inner_runs_env) : 1;
  if (inner_runs < 1) inner_runs = 1;

  int64_t final_argmax = 0;
  float final_argmax_value = 0.0f;

  for (int iter = 0; iter < inner_runs; iter++) {
    std::fprintf(stderr, "[EX] cp9 iter=%d: about to forward\n", iter); std::fflush(stderr);
    // Timing via clock_gettime; keeps main() free of std::chrono deps
    // that pull in wasi-libc-time bits some configurations lack.
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    auto result = module.forward(inputs);
    clock_gettime(CLOCK_MONOTONIC, &t1);
    double inference_ms = (t1.tv_sec - t0.tv_sec) * 1000.0
                        + (t1.tv_nsec - t0.tv_nsec) / 1e6;
    std::fprintf(stderr, "[EX] cp10 iter=%d: forward returned inference_ms=%.1f\n", iter, inference_ms); std::fflush(stderr);
    if (!result.ok()) {
      return fail("Module::forward", result.error());
    }
    auto outputs = std::move(*result);
    if (outputs.empty() || !outputs[0].isTensor()) {
      return fail_msg("forward returned no tensor");
    }

    const auto& out = outputs[0].toTensor();
    if (out.numel() != kNumClasses) {
      std::fprintf(stderr,
                   "EXECUTORCH FAIL: output numel=%zd, expected %lld\n",
                   static_cast<ssize_t>(out.numel()),
                   static_cast<long long>(kNumClasses));
      return 1;
    }
    const float* logits = out.const_data_ptr<float>();

    int64_t argmax = 0;
    float argmax_value = logits[0];
    for (int64_t i = 1; i < kNumClasses; ++i) {
      if (logits[i] > argmax_value) {
        argmax_value = logits[i];
        argmax = i;
      }
    }
    final_argmax = argmax;
    final_argmax_value = argmax_value;

    // Emit RUN: line per iter — bench harness (bench-adopt-executorch-
    // mobilenet-webgpu.sh) collects these and splits warm=0 (cold) vs
    // warm=1+ (warm) via awk.
    std::printf("RUN: inference_ms=%.1f argmax=%lld argmax_value=%.4f samples=%lld warm=%d\n",
                inference_ms,
                static_cast<long long>(argmax),
                argmax_value,
                static_cast<long long>(kNumClasses),
                iter == 0 ? 0 : 1);
    std::fflush(stdout);
  }

  // Legacy EXECUTORCH_OUT: line so drivers that only look for the final
  // gold-shape emit still work when INFLECT_INNER_RUNS is unset.
  std::printf("EXECUTORCH_OUT: argmax=%lld argmax_value=%.4f samples=%lld\n",
              static_cast<long long>(final_argmax),
              final_argmax_value,
              static_cast<long long>(kNumClasses));
  return 0;
}
