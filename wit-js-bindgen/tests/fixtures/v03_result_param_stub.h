/* Stub header for the v0.3 §A1 result<T, E> parameter fixture.
 *
 * Hand-written minimal subset of what wit-bindgen-c would emit —
 * covers only what the generated extension references. Mirrors the
 * `shapes_provider_stub.h` approach.
 */
#ifndef CPYTHON_EXT_V03_RESULT_PARAM_CAP_IMPORT_H
#define CPYTHON_EXT_V03_RESULT_PARAM_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint8_t *ptr;
    size_t len;
} cpython_ext_v03_result_param_cap_import_string_t;

/* result<u32, string> */
typedef struct {
    bool is_err;
    union {
        uint32_t ok;
        cpython_ext_v03_result_param_cap_import_string_t err;
    } val;
} test_v03a1_iface_result_u32_string_t;

/* result (both void) — wit-bindgen-c omits the `val` union entirely. */
typedef struct {
    bool is_err;
} test_v03a1_iface_result_void_void_t;

/* result<u32> (ok-only) */
typedef struct {
    bool is_err;
    union {
        uint32_t ok;
    } val;
} test_v03a1_iface_result_u32_void_t;

/* result<_, string> (err-only) */
typedef struct {
    bool is_err;
    union {
        cpython_ext_v03_result_param_cap_import_string_t err;
    } val;
} test_v03a1_iface_result_void_string_t;

uint32_t test_v03a1_iface_sum_if_ok(test_v03a1_iface_result_u32_string_t *x);
uint32_t test_v03a1_iface_is_err_flag(test_v03a1_iface_result_u32_string_t *x);
uint32_t test_v03a1_iface_unit_is_err(test_v03a1_iface_result_void_void_t *x);
uint32_t test_v03a1_iface_ok_only_sum(test_v03a1_iface_result_u32_void_t *x);
uint32_t test_v03a1_iface_err_only_len(test_v03a1_iface_result_void_string_t *x);

#endif /* CPYTHON_EXT_V03_RESULT_PARAM_CAP_IMPORT_H */
