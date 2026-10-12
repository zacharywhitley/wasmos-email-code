/* Test-only provider for the v0.3 §A3 option<T> parameter fixture. */

#include <stdlib.h>
#include <stdint.h>
#include <stddef.h>
#include "gen/cpython_ext_v03_option_param_cap_import.h"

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

uint32_t test_v03a3_iface_u32_is_some(uint32_t *maybe_x) {
    return maybe_x ? 1 : 0;
}

uint32_t test_v03a3_iface_u32_val_x2(uint32_t *maybe_x) {
    return maybe_x ? (*maybe_x * 2) : 0;
}

uint32_t test_v03a3_iface_rec_sum(test_v03a3_iface_point_t *maybe_x) {
    return maybe_x ? (maybe_x->x + maybe_x->y) : 0;
}

uint32_t test_v03a3_iface_str_len_or_sentinel(cpython_ext_v03_option_param_cap_import_string_t *maybe_x) {
    return maybe_x ? (uint32_t) maybe_x->len : 999;
}
