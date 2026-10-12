/* Test-only provider for the v0.3 §D3 deeply-nested fixture (plan-exact). */

#include <stdlib.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include "gen/cpython_ext_v03_deep_nest_cap_import.h"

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
    const cpython_ext_v03_deep_nest_cap_import_string_t *in,
    cpython_ext_v03_deep_nest_cap_import_string_t *out
) {
    out->len = in->len;
    if (in->len == 0) { out->ptr = NULL; return; }
    out->ptr = (uint8_t *) malloc(in->len);
    if (out->ptr) memcpy(out->ptr, in->ptr, in->len);
    else out->len = 0;
}

static void dup_list_string(
    const cpython_ext_v03_deep_nest_cap_import_list_string_t *in,
    cpython_ext_v03_deep_nest_cap_import_list_string_t *out
) {
    out->len = in->len;
    if (in->len == 0) { out->ptr = NULL; return; }
    out->ptr = (cpython_ext_v03_deep_nest_cap_import_string_t *)
        malloc(sizeof(cpython_ext_v03_deep_nest_cap_import_string_t) * in->len);
    if (!out->ptr) { out->len = 0; return; }
    for (size_t i = 0; i < in->len; i++) {
        dup_string(&in->ptr[i], &out->ptr[i]);
    }
}

void test_v03d3_iface_echo_nested(
    test_v03d3_iface_list_entry_t *xs,
    test_v03d3_iface_list_entry_t *ret
) {
    ret->len = xs->len;
    if (xs->len == 0) { ret->ptr = NULL; return; }
    ret->ptr = (test_v03d3_iface_entry_t *) malloc(sizeof(test_v03d3_iface_entry_t) * xs->len);
    if (!ret->ptr) { ret->len = 0; return; }
    for (size_t i = 0; i < xs->len; i++) {
        const test_v03d3_iface_entry_t *src = &xs->ptr[i];
        test_v03d3_iface_entry_t *dst = &ret->ptr[i];
        dst->v.tag = src->v.tag;
        switch (src->v.tag) {
            case 0: break;  /* empty */
            case 1: dup_list_string(&src->v.val.items, &dst->v.val.items); break;
            default: break;
        }
    }
}
