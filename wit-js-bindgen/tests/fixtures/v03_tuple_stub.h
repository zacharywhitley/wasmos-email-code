/* Stub header for the v0.3 §A2 tuple fixture.
 *
 * Hand-authored to match the emitter's spelling. The emitter uses
 * the interface prefix for anonymous aggregates (via
 * iface_prefix_for_type's CURRENT_IFACE_PREFIX fallback). Keep
 * these typedefs aligned with the generated extension to avoid
 * type-mismatch warnings.
 */
#ifndef CPYTHON_EXT_V03_TUPLE_CAP_IMPORT_H
#define CPYTHON_EXT_V03_TUPLE_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint8_t *ptr;
    size_t len;
} cpython_ext_v03_tuple_cap_import_string_t;

/* tuple<u32, string> */
typedef struct {
    uint32_t f0;
    cpython_ext_v03_tuple_cap_import_string_t f1;
} test_v03a2_iface_tuple2_u32_string_t;

/* tuple<u8, u8, u8, u8> (ipv4) */
typedef struct {
    uint8_t f0;
    uint8_t f1;
    uint8_t f2;
    uint8_t f3;
} test_v03a2_iface_tuple4_u8_u8_u8_u8_t;

/* tuple<string, bool> — nested inner */
typedef struct {
    cpython_ext_v03_tuple_cap_import_string_t f0;
    bool f1;
} test_v03a2_iface_tuple2_string_bool_t;

/* tuple<u32, tuple<string, bool>> */
typedef struct {
    uint32_t f0;
    test_v03a2_iface_tuple2_string_bool_t f1;
} test_v03a2_iface_tuple2_u32_tuple2_string_bool_t;

void test_v03a2_iface_echo_pair(
    test_v03a2_iface_tuple2_u32_string_t *p,
    test_v03a2_iface_tuple2_u32_string_t *ret);
void test_v03a2_iface_ipv4(
    test_v03a2_iface_tuple4_u8_u8_u8_u8_t *a,
    test_v03a2_iface_tuple4_u8_u8_u8_u8_t *ret);
void test_v03a2_iface_nested(
    test_v03a2_iface_tuple2_u32_tuple2_string_bool_t *p,
    test_v03a2_iface_tuple2_u32_tuple2_string_bool_t *ret);

#endif
