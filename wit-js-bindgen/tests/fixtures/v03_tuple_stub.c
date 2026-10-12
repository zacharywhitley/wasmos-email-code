/* Test-only provider for the v0.3 §A2 tuple fixture. */

#include <stdlib.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include "gen/cpython_ext_v03_tuple_cap_import.h"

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

static void dup_string(
    const cpython_ext_v03_tuple_cap_import_string_t *in,
    cpython_ext_v03_tuple_cap_import_string_t *out
) {
    out->len = in->len;
    if (in->len == 0) {
        out->ptr = NULL;
        return;
    }
    out->ptr = (uint8_t *) malloc(in->len);
    if (out->ptr) {
        memcpy(out->ptr, in->ptr, in->len);
    } else {
        out->len = 0;
    }
}

void test_v03a2_iface_echo_pair(
    test_v03a2_iface_tuple2_u32_string_t *p,
    test_v03a2_iface_tuple2_u32_string_t *ret
) {
    ret->f0 = p->f0;
    dup_string(&p->f1, &ret->f1);
}

void test_v03a2_iface_ipv4(
    test_v03a2_iface_tuple4_u8_u8_u8_u8_t *a,
    test_v03a2_iface_tuple4_u8_u8_u8_u8_t *ret
) {
    *ret = *a;
}

void test_v03a2_iface_nested(
    test_v03a2_iface_tuple2_u32_tuple2_string_bool_t *p,
    test_v03a2_iface_tuple2_u32_tuple2_string_bool_t *ret
) {
    ret->f0 = p->f0;
    dup_string(&p->f1.f0, &ret->f1.f0);
    ret->f1.f1 = p->f1.f1;
}
