/* Test-only provider for the v0.3 §C1 multi-interface fixture. */

#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include "gen/cpython_ext_v03_multi_iface_cap_import.h"

void test_v03c1_alpha_greet(
    cpython_ext_v03_multi_iface_cap_import_string_t *name,
    cpython_ext_v03_multi_iface_cap_import_string_t *ret
) {
    const char prefix[] = "Hello, ";
    size_t n = sizeof(prefix) - 1 + name->len;
    uint8_t *p = (uint8_t *) malloc(n > 0 ? n : 1);
    memcpy(p, prefix, sizeof(prefix) - 1);
    if (name->len > 0) memcpy(p + sizeof(prefix) - 1, name->ptr, name->len);
    ret->ptr = p;
    ret->len = n;
}

uint32_t test_v03c1_beta_length(
    cpython_ext_v03_multi_iface_cap_import_string_t *s
) {
    return (uint32_t) s->len;
}
