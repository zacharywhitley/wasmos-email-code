/* Test-only provider for the §A1/§A2/§A3/§B3 shapes fixture.
 *
 * Each host-call echoes its input into the out-param. Heap data
 * returned to the client (strings, variant string payloads) is
 * malloc-duplicated — fixture scope; the harness does not free.
 *
 * The §D6 leak check uses an **explicit mock allocator** per the
 * plan's §D6 literal: compiled with
 *     -DPyMem_Malloc=wasmos_mock_PyMem_Malloc
 *     -DPyMem_Free=wasmos_mock_PyMem_Free
 * every `PyMem_Malloc(...)` call in the emitter-generated C
 * becomes a call to the mock below, which increments a counter
 * on each alloc and free. The Python-side probe reads
 * `_wasmos_mock_alloc_count` and `_wasmos_mock_free_count` via
 * ctypes.c_uint64.in_dll and asserts allocs==frees after N
 * doomed conversions (no leaks).
 */

#include <stdlib.h>
#include <string.h>
#include <stddef.h>
#include <stdint.h>
#include "gen/cpython_ext_shapes_cap_import.h"

/* Mock allocator — plan §D6 literal "mock allocator". These
 * symbols are default-visibility so ctypes can read them from the
 * loaded .so. The command-line `-D` macros rewrite every
 * PyMem_Malloc / PyMem_Free call site in the generated extension
 * to call these wrappers, which forward to plain `malloc`/`free`
 * (keeping allocations observable + tracked under this harness).
 */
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

void test_shapes_shapes_echo_u32s(
    test_shapes_shapes_list_u32_t *xs,
    test_shapes_shapes_list_u32_t *ret
) {
    ret->len = xs->len;
    if (xs->len == 0) { ret->ptr = NULL; return; }
    ret->ptr = (uint32_t *) malloc(sizeof(uint32_t) * xs->len);
    if (ret->ptr) memcpy(ret->ptr, xs->ptr, sizeof(uint32_t) * xs->len);
    else ret->len = 0;
}

void test_shapes_shapes_echo_opt_u32s(
    test_shapes_shapes_list_opt_u32_t *xs,
    test_shapes_shapes_list_opt_u32_t *ret
) {
    ret->len = xs->len;
    if (xs->len == 0) { ret->ptr = NULL; return; }
    ret->ptr = (test_shapes_shapes_opt_u32_t *)
        malloc(sizeof(test_shapes_shapes_opt_u32_t) * xs->len);
    if (ret->ptr) {
        memcpy(ret->ptr, xs->ptr, sizeof(test_shapes_shapes_opt_u32_t) * xs->len);
    } else {
        ret->len = 0;
    }
}

void test_shapes_shapes_echo_points(
    test_shapes_shapes_list_point_t *ps,
    test_shapes_shapes_list_point_t *ret
) {
    ret->len = ps->len;
    if (ps->len == 0) { ret->ptr = NULL; return; }
    ret->ptr = (test_shapes_shapes_point_t *)
        malloc(sizeof(test_shapes_shapes_point_t) * ps->len);
    if (ret->ptr) {
        memcpy(ret->ptr, ps->ptr, sizeof(test_shapes_shapes_point_t) * ps->len);
    } else {
        ret->len = 0;
    }
}

void test_shapes_shapes_echo_strings(
    test_shapes_shapes_list_string_t *ss,
    test_shapes_shapes_list_string_t *ret
) {
    ret->len = ss->len;
    if (ss->len == 0) { ret->ptr = NULL; return; }
    ret->ptr = (cpython_ext_shapes_cap_import_string_t *)
        malloc(sizeof(cpython_ext_shapes_cap_import_string_t) * ss->len);
    if (!ret->ptr) { ret->len = 0; return; }
    for (size_t i = 0; i < ss->len; i++) {
        dup_string(&ss->ptr[i], &ret->ptr[i]);
    }
}

void test_shapes_shapes_echo_line(
    test_shapes_shapes_line_t *l,
    test_shapes_shapes_line_t *ret
) {
    *ret = *l;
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
