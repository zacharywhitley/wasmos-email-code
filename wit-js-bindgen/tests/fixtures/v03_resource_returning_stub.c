/* Test-only provider for the v0.3 §B1 resource-returning fixture.
 *
 * Builder state is a bitmap of flags (one bit per `with-flag` call).
 * Build consumes the builder and emits an outcome holding the popcount.
 * Outcome exposes popcount via `value()`.
 */

#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include "gen/cpython_ext_v03_resource_returning_cap_import.h"

__attribute__((visibility("default")))
uint64_t _wasmos_test_drop_count_builder = 0;
__attribute__((visibility("default")))
uint64_t _wasmos_test_drop_count_outcome = 0;

static int32_t next_builder_handle = 100;
static int32_t next_outcome_handle = 500;

#define TABLE_MAX 64
static uint32_t builder_flags[TABLE_MAX];     /* indexed by handle - 100 */
static uint32_t outcome_values[TABLE_MAX];    /* indexed by handle - 500 */

test_v03b1_iface_own_builder_t test_v03b1_iface_static_builder_new(void) {
    int32_t h = next_builder_handle++;
    builder_flags[h - 100] = 0;
    return (test_v03b1_iface_own_builder_t){ .__handle = h };
}

test_v03b1_iface_own_builder_t test_v03b1_iface_method_builder_with_flag(
    test_v03b1_iface_borrow_builder_t self, bool f
) {
    uint32_t cur = builder_flags[self.__handle - 100];
    if (f) {
        cur = (cur << 1) | 1;
    } else {
        cur = (cur << 1);
    }
    int32_t h = next_builder_handle++;
    builder_flags[h - 100] = cur;
    return (test_v03b1_iface_own_builder_t){ .__handle = h };
}

test_v03b1_iface_own_outcome_t test_v03b1_iface_method_builder_build(
    test_v03b1_iface_borrow_builder_t self
) {
    uint32_t v = builder_flags[self.__handle - 100];
    uint32_t pc = __builtin_popcount(v);
    int32_t h = next_outcome_handle++;
    outcome_values[h - 500] = pc;
    return (test_v03b1_iface_own_outcome_t){ .__handle = h };
}

uint32_t test_v03b1_iface_method_outcome_value(test_v03b1_iface_borrow_outcome_t self) {
    return outcome_values[self.__handle - 500];
}

void test_v03b1_iface_builder_drop_own(test_v03b1_iface_own_builder_t handle) {
    (void) handle;
    _wasmos_test_drop_count_builder++;
}

void test_v03b1_iface_builder_drop_borrow(test_v03b1_iface_borrow_builder_t handle) {
    (void) handle;
}

test_v03b1_iface_borrow_builder_t test_v03b1_iface_borrow_builder(
    test_v03b1_iface_own_builder_t handle
) {
    return (test_v03b1_iface_borrow_builder_t){ .__handle = handle.__handle };
}

void test_v03b1_iface_outcome_drop_own(test_v03b1_iface_own_outcome_t handle) {
    (void) handle;
    _wasmos_test_drop_count_outcome++;
}

void test_v03b1_iface_outcome_drop_borrow(test_v03b1_iface_borrow_outcome_t handle) {
    (void) handle;
}

test_v03b1_iface_borrow_outcome_t test_v03b1_iface_borrow_outcome(
    test_v03b1_iface_own_outcome_t handle
) {
    return (test_v03b1_iface_borrow_outcome_t){ .__handle = handle.__handle };
}
