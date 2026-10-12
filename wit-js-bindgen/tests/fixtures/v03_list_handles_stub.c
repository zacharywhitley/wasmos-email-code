/* Test-only provider for the v0.3 §B3 list-of-handles fixture. */

#include <stdlib.h>
#include <stdint.h>
#include <stddef.h>
#include "gen/cpython_ext_v03_list_handles_cap_import.h"

__attribute__((visibility("default")))
uint64_t _wasmos_test_drop_count_token = 0;

static int32_t next_handle = 1000;

test_v03b3_iface_own_token_t test_v03b3_iface_static_token_new(void) {
    return (test_v03b3_iface_own_token_t){ .__handle = next_handle++ };
}

uint32_t test_v03b3_iface_method_token_id(test_v03b3_iface_borrow_token_t self) {
    return (uint32_t) self.__handle;
}

void test_v03b3_iface_collect(
    test_v03b3_iface_list_borrow_token_t *ts,
    test_v03b3_iface_list_u32_t *ret
) {
    ret->len = ts->len;
    if (ts->len == 0) { ret->ptr = NULL; return; }
    ret->ptr = (uint32_t *) malloc(sizeof(uint32_t) * ts->len);
    for (size_t i = 0; i < ts->len; i++) {
        ret->ptr[i] = (uint32_t) ts->ptr[i].__handle;
    }
    /* No drop — these are borrows. */
}

uint32_t test_v03b3_iface_harvest(test_v03b3_iface_list_own_token_t *ts) {
    uint32_t sum = 0;
    for (size_t i = 0; i < ts->len; i++) {
        sum += (uint32_t) ts->ptr[i].__handle;
    }
    /* Own semantics: each element was moved into this function; count
     * them as drops. */
    _wasmos_test_drop_count_token += ts->len;
    return sum;
}

void test_v03b3_iface_token_drop_own(test_v03b3_iface_own_token_t handle) {
    (void) handle;
    _wasmos_test_drop_count_token++;
}

void test_v03b3_iface_token_drop_borrow(test_v03b3_iface_borrow_token_t handle) {
    (void) handle;
}

test_v03b3_iface_borrow_token_t test_v03b3_iface_borrow_token(
    test_v03b3_iface_own_token_t handle
) {
    return (test_v03b3_iface_borrow_token_t){ .__handle = handle.__handle };
}
