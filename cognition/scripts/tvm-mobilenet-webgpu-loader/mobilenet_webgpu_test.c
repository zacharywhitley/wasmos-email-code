/*
 * MobileNetV2 WebGPU wasm-side test — sibling of
 * `~/git/tegmentum/tvm-rt-wasm/test/encoder_webgpu_test.c`. Loads the
 * TVM-compiled MobileNet WebGPU bundle (mob_devc.o + lib0.o) via
 * TVM's system library, runs inference on a fixed-input sample,
 * and prints `TVM_OUT: argmax=<n> argmax_value=<f>` per iteration.
 *
 * # Warm-vs-cold discipline
 *
 * Reads `INFLECT_INNER_RUNS` from the environment (default 1).
 * Creates the VM and reads the input ONCE, then loops the inference
 * that many times inside main(). Iteration 0 is cold — the VM's
 * kernel-registration, WebGPU device setup, WGSL shader compile,
 * and every one-time cost happens here. Iterations 1..N are warm
 * — same VM instance, same input tensor (already in memory), just
 * `Run + GetOutput`. Prints:
 *
 *   TVM_OUT: argmax=<n> argmax_value=<f> samples=1000 warm=0   (iter 0)
 *   TVM_OUT: argmax=<n> argmax_value=<f> samples=1000 warm=1   (iter 1..N)
 *
 * The driver (web/test/tvm-mobilenet-webgpu-adopt.headless.mjs)
 * parses each TVM_OUT line separately so the harness can split cold
 * from warm, mirroring the ORT/TVM wasi:nn family discipline.
 *
 * # Why one wasi:cli/run call, not N
 *
 * Empirically verified 2026-08-25: calling wasi:cli/run@0.2.0#run
 * twice on the same instance handle traps with "unreachable" at
 * wasi-libc's atexit / crt cleanup. The wasi:cli/command spec runs
 * main() ONCE per instance; re-entry is undefined. Looping INSIDE
 * main() sidesteps this cleanly — no WIT world changes needed,
 * no wit-bindgen c generation.
 */

#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <dlpack/dlpack.h>
#include <relax_vm.h>

extern int register_all_mob_kernels(void);

extern const char *TVMGetLastError(void);

#define RUN(_expr, _msg)                                                                           \
    do {                                                                                           \
        int _status = (_expr);                                                                     \
        if (_status != 0) {                                                                        \
            fprintf(stderr, "[mobilenet_webgpu_test] %s failed status=%d err=%s\n", _msg, _status, \
                    TVMGetLastError() ? TVMGetLastError() : "(null)");                             \
            return _status;                                                                        \
        }                                                                                          \
    } while (0)

static int read_all(const char *path, void *buf, size_t bytes) {
    FILE *fp = fopen(path, "rb");
    if (!fp) {
        fprintf(stderr, "[mobilenet_webgpu_test] cannot open %s: %s\n", path, strerror(errno));
        return -1;
    }
    size_t got = fread(buf, 1, bytes, fp);
    fclose(fp);
    if (got != bytes) {
        fprintf(stderr, "[mobilenet_webgpu_test] short read %s: %zu/%zu\n", path, got, bytes);
        return -1;
    }
    return 0;
}

/* MobileNetV2 fixed shape: 1x3x224x224 fp32 in, 1x{1000,1001} fp32 out.
 *
 * OUTPUT_ELEMENTS is compile-time overridable so the LiteRT-derived
 * variant (Path A of docs/wasi-nn-litert-webgpu-scoping.md — 1001-class
 * head with background at 0) can build from the same source with
 * `-DOUTPUT_ELEMENTS=1001`.  build.sh honors OUTPUT_ELEMENTS env for
 * the variant builds. */
#define INPUT_N   1
#define INPUT_C   3
#define INPUT_H   224
#define INPUT_W   224
#define INPUT_ELEMENTS (INPUT_N * INPUT_C * INPUT_H * INPUT_W)
#ifndef OUTPUT_ELEMENTS
#define OUTPUT_ELEMENTS 1000
#endif

static int parse_inner_runs(void) {
    const char *s = getenv("INFLECT_INNER_RUNS");
    if (!s || !*s) return 1;
    int n = atoi(s);
    return n > 0 ? n : 1;
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "Usage: %s <fixture-dir>\n", argv[0]);
        return 2;
    }
    const char *dir = argv[1];
    int inner_runs = parse_inner_runs();
    char path[1024];

    /* Input tensor 1x3x224x224 fp32 (600KB). */
    static float input_data[INPUT_ELEMENTS];
    snprintf(path, sizeof(path), "%s/mobilenetv2_sample.bin", dir);
    RUN(read_all(path, input_data, sizeof(input_data)), "read mobilenetv2_sample.bin");

    RUN(register_all_mob_kernels(), "register mobilenet kernels + mob_library_ctx");

    DLDevice cpu = {kDLCPU, 0};
    DLDevice gpu = {kDLWebGPU, 0};
    DLDataType f32 = {kDLFloat, 32, 1};

    int64_t input_shape[4] = {INPUT_N, INPUT_C, INPUT_H, INPUT_W};

    DLTensor input_t = {.data = input_data, .device = cpu, .ndim = 4, .dtype = f32,
                        .shape = input_shape, .strides = NULL, .byte_offset = 0};

    fprintf(stderr, "[mobilenet_webgpu_test] creating VM (system library, WebGPU device); inner_runs=%d\n",
            inner_runs);

    /* Two-device: WebGPU at 0 (primary), CPU at 1 (helpers). */
    DLDevice dev_list[2] = {gpu, cpu};
    TVM_RT_WASM_RelaxVirtualMachine vm =
        TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix("mob_", dev_list, 2);
    if (!vm) {
        fprintf(stderr, "[mobilenet_webgpu_test] VM create failed: %s\n",
                TVMGetLastError() ? TVMGetLastError() : "(null)");
        return 1;
    }

    int n_in = TVM_RT_WASM_RelaxVirtualMachineGetNumInputs(vm, NULL);
    fprintf(stderr, "[mobilenet_webgpu_test] main() num_inputs=%d\n", n_in);

    /* Set input once — same tensor for every warm iteration. */
    RUN(TVM_RT_WASM_RelaxVirtualMachineSetInput(vm, NULL, 0, &input_t), "set input 0 (data)");

    /* Output buffer: reused across iterations. */
    int64_t output_shape[2] = {1, OUTPUT_ELEMENTS};
    static float output_data[OUTPUT_ELEMENTS];
    DLTensor output_t = {.data = output_data, .device = cpu, .ndim = 2, .dtype = f32,
                         .shape = output_shape, .strides = NULL, .byte_offset = 0};

    for (int iter = 0; iter < inner_runs; iter++) {
        fprintf(stderr, "[mobilenet_webgpu_test] running main() iter=%d (%s)\n",
                iter, iter == 0 ? "cold" : "warm");

        struct timespec t0, t1;
        clock_gettime(CLOCK_MONOTONIC, &t0);
        RUN(TVM_RT_WASM_RelaxVirtualMachineRun(vm, NULL), "run main");
        RUN(TVM_RT_WASM_RelaxVirtualMachineGetOutput(vm, NULL, 0, &output_t), "get output 0");
        clock_gettime(CLOCK_MONOTONIC, &t1);

        double iter_ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0 +
                         (double)(t1.tv_nsec - t0.tv_nsec) / 1000000.0;

        /* Argmax + argmax_value. */
        int argmax = 0;
        float argmax_value = output_data[0];
        for (int i = 1; i < OUTPUT_ELEMENTS; i++) {
            if (output_data[i] > argmax_value) {
                argmax_value = output_data[i];
                argmax = i;
            }
        }

        printf("TVM_OUT: argmax=%d argmax_value=%.4f samples=%d warm=%d inference_ms=%.1f\n",
               argmax, argmax_value, OUTPUT_ELEMENTS, iter == 0 ? 0 : 1, iter_ms);
        fflush(stdout);
    }

    TVM_RT_WASM_RelaxVirtualMachineFree(vm);
    return 0;
}
