/* Test-only provider for the v0.3 §D2 nested-variants fixture. */

#include <stdlib.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include "gen/cpython_ext_v03_nested_variants_cap_import.h"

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

void test_v03d2_iface_echo_outer(
    test_v03d2_iface_outer_t *o,
    test_v03d2_iface_outer_t *ret
) {
    ret->tag = o->tag;
    switch (o->tag) {
        case 0:  /* x */
            break;
        case 1:  /* y(inner) */
            ret->val.y.tag = o->val.y.tag;
            if (o->val.y.tag == 1) {
                ret->val.y.val.b = o->val.y.val.b;
            }
            break;
        case 2: {  /* z(string) */
            size_t n = o->val.z.len;
            ret->val.z.len = n;
            if (n > 0) {
                ret->val.z.ptr = (uint8_t *) malloc(n);
                if (ret->val.z.ptr) memcpy(ret->val.z.ptr, o->val.z.ptr, n);
                else ret->val.z.len = 0;
            } else {
                ret->val.z.ptr = NULL;
            }
            break;
        }
        default:
            break;
    }
}
