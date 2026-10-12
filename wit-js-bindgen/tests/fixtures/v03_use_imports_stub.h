/* Stub header for the v0.3 §C2 use-imports fixture. */
#ifndef CPYTHON_EXT_V03_USE_IMPORTS_CAP_IMPORT_H
#define CPYTHON_EXT_V03_USE_IMPORTS_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct test_v03c2_types_point_t {
    uint32_t x;
    uint32_t y;
} test_v03c2_types_point_t;

typedef uint8_t test_v03c2_types_color_t;
#define TEST_V03C2_TYPES_COLOR_RED   0
#define TEST_V03C2_TYPES_COLOR_GREEN 1
#define TEST_V03C2_TYPES_COLOR_BLUE  2

/* Alias typedefs that wit-bindgen-c generates for the drawer's
 * use-imported names. */
typedef test_v03c2_types_point_t test_v03c2_drawer_point_t;
typedef test_v03c2_types_color_t test_v03c2_drawer_color_t;

uint32_t test_v03c2_drawer_draw(test_v03c2_drawer_point_t *p, test_v03c2_drawer_color_t c);

#endif
