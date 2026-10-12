/* Stub header for the v0.3 §B3 list-of-handles fixture. */
#ifndef CPYTHON_EXT_V03_LIST_HANDLES_CAP_IMPORT_H
#define CPYTHON_EXT_V03_LIST_HANDLES_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct test_v03b3_iface_own_token_t { int32_t __handle; } test_v03b3_iface_own_token_t;
typedef struct test_v03b3_iface_borrow_token_t { int32_t __handle; } test_v03b3_iface_borrow_token_t;

typedef struct {
    test_v03b3_iface_borrow_token_t *ptr;
    size_t len;
} test_v03b3_iface_list_borrow_token_t;

typedef struct {
    test_v03b3_iface_own_token_t *ptr;
    size_t len;
} test_v03b3_iface_list_own_token_t;

typedef struct {
    uint32_t *ptr;
    size_t len;
} test_v03b3_iface_list_u32_t;

test_v03b3_iface_own_token_t test_v03b3_iface_static_token_new(void);
uint32_t test_v03b3_iface_method_token_id(test_v03b3_iface_borrow_token_t self);
void test_v03b3_iface_collect(test_v03b3_iface_list_borrow_token_t *ts, test_v03b3_iface_list_u32_t *ret);
uint32_t test_v03b3_iface_harvest(test_v03b3_iface_list_own_token_t *ts);
void test_v03b3_iface_token_drop_own(test_v03b3_iface_own_token_t handle);
void test_v03b3_iface_token_drop_borrow(test_v03b3_iface_borrow_token_t handle);
test_v03b3_iface_borrow_token_t test_v03b3_iface_borrow_token(test_v03b3_iface_own_token_t handle);

extern uint64_t _wasmos_test_drop_count_token;

#endif
