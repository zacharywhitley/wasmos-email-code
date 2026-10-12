/* Test-only provider for the Checkpoint-C §C6 counter fixture.
 *
 * Stubs the four wit-bindgen-c host symbols the generated extension
 * calls. Keeps two atomics ctypes can read from Python side so the
 * dealloc-exactly-once assertion observes host-side state directly:
 *
 *   _wasmos_test_drop_count_counter — monotonically increases on
 *                                     every drop_own call.
 *   _wasmos_test_live_count_counter — number of counter resources
 *                                     the stub currently sees as
 *                                     alive (incremented on new,
 *                                     decremented on drop).
 *
 * Both symbols have default visibility so ctypes.c_uint64.in_dll
 * can read them from the loaded .so.
 */

#include <stdint.h>
#include "gen/cpython_ext_counter_cap_import.h"

static uint32_t _next_handle = 1;

__attribute__((visibility("default")))
uint64_t _wasmos_test_drop_count_counter = 0;

__attribute__((visibility("default")))
uint64_t _wasmos_test_live_count_counter = 0;

test_counter_counter_own_counter_t
test_counter_counter_static_counter_new(void) {
    test_counter_counter_own_counter_t h;
    h.__handle = (int32_t) _next_handle++;
    _wasmos_test_live_count_counter++;
    return h;
}

void test_counter_counter_method_counter_increment(
    test_counter_counter_borrow_counter_t self
) {
    (void) self;
}

uint32_t test_counter_counter_method_counter_value(
    test_counter_counter_borrow_counter_t self
) {
    (void) self;
    return 42;
}

void test_counter_counter_counter_drop_own(
    test_counter_counter_own_counter_t self
) {
    (void) self;
    _wasmos_test_drop_count_counter++;
    if (_wasmos_test_live_count_counter > 0) {
        _wasmos_test_live_count_counter--;
    }
}

/* Plan §C6 method_takes_own: own<counter> arg is consumed; this
 * provider stub increments the drop counter so the Python-side
 * probe can assert the host saw EXACTLY ONE drop per transfer. */
uint32_t test_counter_counter_static_counter_into_value(
    test_counter_counter_own_counter_t c
) {
    (void) c;
    _wasmos_test_drop_count_counter++;
    if (_wasmos_test_live_count_counter > 0) {
        _wasmos_test_live_count_counter--;
    }
    return 777;
}

/* Second resource type for the cross-type rejection check. */
static uint32_t _token_next = 1000;

test_counter_counter_own_token_t
test_counter_counter_static_token_new(void) {
    test_counter_counter_own_token_t h;
    h.__handle = (int32_t) _token_next++;
    return h;
}

void test_counter_counter_token_drop_own(
    test_counter_counter_own_token_t self
) {
    (void) self;
}
