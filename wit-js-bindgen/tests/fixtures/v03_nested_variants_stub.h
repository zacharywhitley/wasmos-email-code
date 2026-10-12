/* Stub header for the v0.3 §D2 nested-variants fixture. */
#ifndef CPYTHON_EXT_V03_NESTED_VARIANTS_CAP_IMPORT_H
#define CPYTHON_EXT_V03_NESTED_VARIANTS_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct cpython_ext_v03_nested_variants_cap_import_string_t {
    uint8_t *ptr;
    size_t len;
} cpython_ext_v03_nested_variants_cap_import_string_t;

typedef struct test_v03d2_iface_inner_t {
    uint8_t tag;
    union {
        uint32_t b;
    } val;
} test_v03d2_iface_inner_t;

typedef struct test_v03d2_iface_outer_t {
    uint8_t tag;
    union {
        test_v03d2_iface_inner_t y;
        cpython_ext_v03_nested_variants_cap_import_string_t z;
    } val;
} test_v03d2_iface_outer_t;

void test_v03d2_iface_echo_outer(test_v03d2_iface_outer_t *o, test_v03d2_iface_outer_t *ret);

#endif
