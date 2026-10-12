/* Stub header for the v0.3 §A3 option<T> parameter fixture. */
#ifndef CPYTHON_EXT_V03_OPTION_PARAM_CAP_IMPORT_H
#define CPYTHON_EXT_V03_OPTION_PARAM_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct cpython_ext_v03_option_param_cap_import_string_t {
    uint8_t *ptr;
    size_t len;
} cpython_ext_v03_option_param_cap_import_string_t;

typedef struct test_v03a3_iface_point_t {
    uint32_t x;
    uint32_t y;
} test_v03a3_iface_point_t;

uint32_t test_v03a3_iface_u32_is_some(uint32_t *maybe_x);
uint32_t test_v03a3_iface_u32_val_x2(uint32_t *maybe_x);
uint32_t test_v03a3_iface_rec_sum(test_v03a3_iface_point_t *maybe_x);
uint32_t test_v03a3_iface_str_len_or_sentinel(cpython_ext_v03_option_param_cap_import_string_t *maybe_x);

#endif
