/* Stub header for the v0.3 §D3 deeply-nested fixture (plan-exact). */
#ifndef CPYTHON_EXT_V03_DEEP_NEST_CAP_IMPORT_H
#define CPYTHON_EXT_V03_DEEP_NEST_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct cpython_ext_v03_deep_nest_cap_import_string_t {
    uint8_t *ptr;
    size_t len;
} cpython_ext_v03_deep_nest_cap_import_string_t;

typedef struct {
    cpython_ext_v03_deep_nest_cap_import_string_t *ptr;
    size_t len;
} cpython_ext_v03_deep_nest_cap_import_list_string_t;

typedef struct test_v03d3_iface_payload_t {
    uint8_t tag;
    union {
        cpython_ext_v03_deep_nest_cap_import_list_string_t items;
    } val;
} test_v03d3_iface_payload_t;

typedef struct test_v03d3_iface_entry_t {
    test_v03d3_iface_payload_t v;
} test_v03d3_iface_entry_t;

typedef struct {
    test_v03d3_iface_entry_t *ptr;
    size_t len;
} test_v03d3_iface_list_entry_t;

void test_v03d3_iface_echo_nested(
    test_v03d3_iface_list_entry_t *xs,
    test_v03d3_iface_list_entry_t *ret);

#endif
