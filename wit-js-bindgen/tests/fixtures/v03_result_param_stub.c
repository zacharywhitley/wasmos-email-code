/* Test-only provider for the v0.3 §A1 result<T, E> parameter fixture.
 *
 * Each host-call observes which arm of the input result arrived and
 * returns a primitive the Python-side probe can inspect. The mock
 * allocator is shared with the §D6-pattern leak check — every
 * PyMem_Malloc / PyMem_Free call in the emitter-generated extension
 * is rewritten via `-DPyMem_Malloc=wasmos_mock_PyMem_Malloc` to call
 * the counters below.
 */

#include <stdlib.h>
#include <stdint.h>
#include <stddef.h>
#include "gen/cpython_ext_v03_result_param_cap_import.h"

__attribute__((visibility("default")))
uint64_t _wasmos_mock_alloc_count = 0;
__attribute__((visibility("default")))
uint64_t _wasmos_mock_free_count = 0;

__attribute__((visibility("default")))
void *wasmos_mock_PyMem_Malloc(size_t n) {
    _wasmos_mock_alloc_count++;
    return malloc(n);
}

__attribute__((visibility("default")))
void wasmos_mock_PyMem_Free(void *p) {
    if (p) {
        _wasmos_mock_free_count++;
        free(p);
    }
}

uint32_t test_v03a1_iface_sum_if_ok(test_v03a1_iface_result_u32_string_t *x) {
    if (!x->is_err) {
        return x->val.ok * 2;
    }
    return (uint32_t) x->val.err.len * 100;
}

uint32_t test_v03a1_iface_is_err_flag(test_v03a1_iface_result_u32_string_t *x) {
    return x->is_err ? 1 : 0;
}

uint32_t test_v03a1_iface_unit_is_err(test_v03a1_iface_result_void_void_t *x) {
    return x->is_err ? 1 : 0;
}

uint32_t test_v03a1_iface_ok_only_sum(test_v03a1_iface_result_u32_void_t *x) {
    if (!x->is_err) {
        return x->val.ok * 2;
    }
    return 0;
}

uint32_t test_v03a1_iface_err_only_len(test_v03a1_iface_result_void_string_t *x) {
    if (x->is_err) {
        return (uint32_t) x->val.err.len;
    }
    return 0;
}
