/* Stub header for the v0.3 §C3 bidirectional-types fixture. */
#ifndef CPYTHON_EXT_V03_BIDIRECTIONAL_CAP_IMPORT_H
#define CPYTHON_EXT_V03_BIDIRECTIONAL_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef uint8_t test_v03c3_iface_color_t;
#define TEST_V03C3_IFACE_COLOR_RED   0
#define TEST_V03C3_IFACE_COLOR_GREEN 1
#define TEST_V03C3_IFACE_COLOR_BLUE  2

typedef struct test_v03c3_iface_point_t {
    uint32_t x;
    uint32_t y;
} test_v03c3_iface_point_t;

test_v03c3_iface_color_t test_v03c3_iface_pick_color(void);
uint32_t test_v03c3_iface_use_color(test_v03c3_iface_color_t c);
void test_v03c3_iface_make_point(uint32_t x, uint32_t y, test_v03c3_iface_point_t *ret);
uint32_t test_v03c3_iface_sum_point(test_v03c3_iface_point_t *p);

#endif
