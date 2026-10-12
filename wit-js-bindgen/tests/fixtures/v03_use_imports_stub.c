/* Test-only provider for the v0.3 §C2 use-imports fixture. */

#include <stdlib.h>
#include <stdint.h>
#include "gen/cpython_ext_v03_use_imports_cap_import.h"

uint32_t test_v03c2_drawer_draw(test_v03c2_drawer_point_t *p, test_v03c2_drawer_color_t c) {
    /* Encode point.x, point.y, and color into a single u32:
     *     low  byte: x
     *     mid  byte: y
     *     high byte: color
     */
    return (uint32_t) ((c & 0xff) << 16) | ((p->y & 0xff) << 8) | (p->x & 0xff);
}
