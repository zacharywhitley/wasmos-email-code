/* Stub header for the v0.3 §B1 resource-returning fixture. */
#ifndef CPYTHON_EXT_V03_RESOURCE_RETURNING_CAP_IMPORT_H
#define CPYTHON_EXT_V03_RESOURCE_RETURNING_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct test_v03b1_iface_own_builder_t { int32_t __handle; } test_v03b1_iface_own_builder_t;
typedef struct test_v03b1_iface_borrow_builder_t { int32_t __handle; } test_v03b1_iface_borrow_builder_t;
typedef struct test_v03b1_iface_own_outcome_t { int32_t __handle; } test_v03b1_iface_own_outcome_t;
typedef struct test_v03b1_iface_borrow_outcome_t { int32_t __handle; } test_v03b1_iface_borrow_outcome_t;

test_v03b1_iface_own_builder_t test_v03b1_iface_static_builder_new(void);
test_v03b1_iface_own_builder_t test_v03b1_iface_method_builder_with_flag(test_v03b1_iface_borrow_builder_t self, bool f);
test_v03b1_iface_own_outcome_t test_v03b1_iface_method_builder_build(test_v03b1_iface_borrow_builder_t self);
uint32_t test_v03b1_iface_method_outcome_value(test_v03b1_iface_borrow_outcome_t self);
void test_v03b1_iface_builder_drop_own(test_v03b1_iface_own_builder_t handle);
void test_v03b1_iface_builder_drop_borrow(test_v03b1_iface_borrow_builder_t handle);
test_v03b1_iface_borrow_builder_t test_v03b1_iface_borrow_builder(test_v03b1_iface_own_builder_t handle);
void test_v03b1_iface_outcome_drop_own(test_v03b1_iface_own_outcome_t handle);
void test_v03b1_iface_outcome_drop_borrow(test_v03b1_iface_borrow_outcome_t handle);
test_v03b1_iface_borrow_outcome_t test_v03b1_iface_borrow_outcome(test_v03b1_iface_own_outcome_t handle);

/* Test-only drop counter. Exposed via default visibility so the probe
 * can read it via ctypes. */
extern uint64_t _wasmos_test_drop_count_builder;
extern uint64_t _wasmos_test_drop_count_outcome;

#endif
