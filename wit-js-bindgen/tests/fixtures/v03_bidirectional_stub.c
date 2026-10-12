/* Test-only provider for the v0.3 §C3 bidirectional-types fixture. */

#include <stdint.h>
#include "gen/cpython_ext_v03_bidirectional_cap_import.h"

test_v03c3_iface_color_t test_v03c3_iface_pick_color(void) {
    return TEST_V03C3_IFACE_COLOR_GREEN;
}

uint32_t test_v03c3_iface_use_color(test_v03c3_iface_color_t c) {
    return (uint32_t) c;
}

void test_v03c3_iface_make_point(uint32_t x, uint32_t y, test_v03c3_iface_point_t *ret) {
    ret->x = x;
    ret->y = y;
}

uint32_t test_v03c3_iface_sum_point(test_v03c3_iface_point_t *p) {
    return p->x + p->y;
}
