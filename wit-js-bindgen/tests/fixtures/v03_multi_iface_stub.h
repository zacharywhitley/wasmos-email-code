/* Stub header for the v0.3 §C1 multi-interface fixture. */
#ifndef CPYTHON_EXT_V03_MULTI_IFACE_CAP_IMPORT_H
#define CPYTHON_EXT_V03_MULTI_IFACE_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint8_t *ptr;
    size_t len;
} cpython_ext_v03_multi_iface_cap_import_string_t;

void test_v03c1_alpha_greet(
    cpython_ext_v03_multi_iface_cap_import_string_t *name,
    cpython_ext_v03_multi_iface_cap_import_string_t *ret);
uint32_t test_v03c1_beta_length(
    cpython_ext_v03_multi_iface_cap_import_string_t *s);

#endif
