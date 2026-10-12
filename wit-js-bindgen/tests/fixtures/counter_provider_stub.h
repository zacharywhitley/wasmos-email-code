/* Minimal stub header — mimics the subset of wit-bindgen-c's
 * `cpython_ext_counter_cap_import.h` that the emitted counter cap
 * module actually references. Hand-written so this fixture does not
 * need wit-bindgen-c on PATH.
 *
 * Scope: counter has no strings/lists/records — just a resource with
 * three methods, so we only need the handle structs + the host-call
 * prototypes.
 */
#ifndef CPYTHON_EXT_COUNTER_CAP_IMPORT_H
#define CPYTHON_EXT_COUNTER_CAP_IMPORT_H

#include <stdint.h>

typedef struct { int32_t __handle; } test_counter_counter_own_counter_t;
typedef struct { int32_t __handle; } test_counter_counter_borrow_counter_t;

typedef struct { int32_t __handle; } test_counter_counter_own_token_t;
typedef struct { int32_t __handle; } test_counter_counter_borrow_token_t;

test_counter_counter_own_counter_t
test_counter_counter_static_counter_new(void);

void test_counter_counter_method_counter_increment(
    test_counter_counter_borrow_counter_t self
);

uint32_t test_counter_counter_method_counter_value(
    test_counter_counter_borrow_counter_t self
);

void test_counter_counter_counter_drop_own(
    test_counter_counter_own_counter_t self
);

/* Plan §C6 method_takes_own: consumes `own<counter>` and returns u32.
 * The stub increments the drop counter (component-model semantics:
 * giving an own<T> to a method transfers ownership, which drops at
 * the end of the called function's scope). */
uint32_t test_counter_counter_static_counter_into_value(
    test_counter_counter_own_counter_t c
);

/* Second resource for the plan §D6 "resource type-mismatch at call
 * site" bullet. The probe never calls these — they only need to
 * link so the generated module loads. */
test_counter_counter_own_token_t
test_counter_counter_static_token_new(void);

void test_counter_counter_token_drop_own(
    test_counter_counter_own_token_t self
);

#endif
