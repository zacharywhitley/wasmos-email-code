/*
 * setjmp.h — stub for WASM builds with NO_LONGJMP.
 *
 * wasi-sdk's setjmp.h errors out unless exception handling is enabled.
 * Since we build with NO_LONGJMP, setjmp/longjmp are never called at
 * runtime. This stub provides type definitions and no-op implementations
 * to satisfy the compiler.
 */

#ifndef _WASM_STUB_SETJMP_H
#define _WASM_STUB_SETJMP_H

typedef long jmp_buf[16];

static inline int setjmp(jmp_buf env) {
    (void)env;
    return 0;
}

static inline __attribute__((noreturn)) void longjmp(void *env, int val) {
    (void)env;
    (void)val;
    __builtin_trap();
}

#endif /* _WASM_STUB_SETJMP_H */
