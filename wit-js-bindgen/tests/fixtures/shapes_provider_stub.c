/* Test-only provider for the §A1/§A2/§A3/§B3 shapes fixture.
 *
 * Each host-call echoes its input into the out-param. Heap data
 * returned to the client (strings, variant string payloads) is
 * malloc-duplicated — fixture scope; the harness does not free.
 *
 * The §D6 leak check uses CPython's `tracemalloc` (which hooks
 * PyMem_Malloc / PyMem_Free globally) to observe net allocation
 * after N doomed conversions. No in-stub counters needed — the
 * extension's PyMem usage is already tracked by Python itself.
 */

#include <stdlib.h>
#include <string.h>
#include <stddef.h>
#include <stdint.h>
#include "gen/cpython_ext_shapes_cap_import.h"

static void dup_string(
    const cpython_ext_shapes_cap_import_string_t *in,
    cpython_ext_shapes_cap_import_string_t *out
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

void test_shapes_shapes_echo_str(
    cpython_ext_shapes_cap_import_string_t *x,
    test_shapes_shapes_my_str_t *ret
) {
    dup_string(x, ret);
}

void test_shapes_shapes_echo_color(
    test_shapes_shapes_color_t c,
    test_shapes_shapes_color_t *ret
) {
    *ret = c;
}

void test_shapes_shapes_echo_perms(
    test_shapes_shapes_perms_t p,
    test_shapes_shapes_perms_t *ret
) {
    *ret = p;
}

/* Return the FIRST element of the input list, deeply copied so the
 * list buffer the caller frees doesn't dangle for the returned
 * variant's inner heap bits.
 */
void test_shapes_shapes_echo_syn_list(
    test_shapes_shapes_list_syn_t *vs,
    test_shapes_shapes_syn_t *ret
) {
    if (vs->len == 0) {
        ret->tag = 0; /* "none" */
        return;
    }
    const test_shapes_shapes_syn_t *src = &vs->ptr[0];
    ret->tag = src->tag;
    switch (src->tag) {
        case 0: /* none */
            break;
        case 1: /* i32-case */
            ret->val.i32_case = src->val.i32_case;
            break;
        case 2: /* str-case */
            dup_string(&src->val.str_case, &ret->val.str_case);
            break;
        case 3: /* rec-case */
            ret->val.rec_case.a = src->val.rec_case.a;
            dup_string(&src->val.rec_case.b, &ret->val.rec_case.b);
            break;
        default:
            break;
    }
}
