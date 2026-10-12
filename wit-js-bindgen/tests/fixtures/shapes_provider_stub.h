/* Stub header for the §A1/§A2/§A3/§B3 shapes fixture.
 *
 * Hand-written minimal subset of what wit-bindgen-c would emit —
 * covers only what the generated extension references, matching the
 * same approach as `counter_provider_stub.h`.
 */
#ifndef CPYTHON_EXT_SHAPES_CAP_IMPORT_H
#define CPYTHON_EXT_SHAPES_CAP_IMPORT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint8_t *ptr;
    size_t len;
} cpython_ext_shapes_cap_import_string_t;

/* §A1 — type alias `type my-str = string`. wit-bindgen-c reuses the
 * world string type for aliases. */
typedef cpython_ext_shapes_cap_import_string_t test_shapes_shapes_my_str_t;

/* §A2 — enum color { red, green, blue } */
typedef uint8_t test_shapes_shapes_color_t;
#define TEST_SHAPES_SHAPES_COLOR_RED   0
#define TEST_SHAPES_SHAPES_COLOR_GREEN 1
#define TEST_SHAPES_SHAPES_COLOR_BLUE  2

/* §A3 — flags perms { read, write, execute } (≤ 8 bits) */
typedef uint64_t test_shapes_shapes_perms_t;
#define TEST_SHAPES_SHAPES_PERMS_READ    (1ULL << 0)
#define TEST_SHAPES_SHAPES_PERMS_WRITE   (1ULL << 1)
#define TEST_SHAPES_SHAPES_PERMS_EXECUTE (1ULL << 2)

/* §B3 — record kv { a: u32, b: string } */
typedef struct {
    uint32_t a;
    cpython_ext_shapes_cap_import_string_t b;
} test_shapes_shapes_kv_t;

/* §B3 — variant syn { none, i32-case(s32), str-case(string), rec-case(kv) } */
typedef struct {
    uint8_t tag;
    union {
        int32_t i32_case;
        cpython_ext_shapes_cap_import_string_t str_case;
        test_shapes_shapes_kv_t rec_case;
    } val;
} test_shapes_shapes_syn_t;

/* list<syn> */
typedef struct {
    test_shapes_shapes_syn_t *ptr;
    size_t len;
} test_shapes_shapes_list_syn_t;

/* §A6 — point + nested line.
 * The emitter uses `record point { x: u32, y: u32 }` and
 * `record line { start: point, end: point }` (field names chosen
 * to avoid WIT reserved keywords).
 */
typedef struct {
    uint32_t x;
    uint32_t y;
} test_shapes_shapes_point_t;

typedef struct {
    test_shapes_shapes_point_t start;
    test_shapes_shapes_point_t end;
} test_shapes_shapes_line_t;

/* §A4 — list<u32> + list<point> + list<string> + list<option<u32>> */
typedef struct { uint32_t *ptr; size_t len; } test_shapes_shapes_list_u32_t;
typedef struct { test_shapes_shapes_point_t *ptr; size_t len; } test_shapes_shapes_list_point_t;
typedef struct { cpython_ext_shapes_cap_import_string_t *ptr; size_t len; } test_shapes_shapes_list_string_t;

/* §A4 — option<u32> via named alias `opt-u32` */
typedef struct { bool is_some; uint32_t val; } test_shapes_shapes_opt_u32_t;
typedef struct { test_shapes_shapes_opt_u32_t *ptr; size_t len; } test_shapes_shapes_list_opt_u32_t;

/* Host-call prototypes exactly as the generator references them. */
void test_shapes_shapes_echo_str(
    cpython_ext_shapes_cap_import_string_t *x,
    test_shapes_shapes_my_str_t *ret
);
/* wit-bindgen-c returns enum/flags DIRECTLY (not via out-param). */
test_shapes_shapes_color_t test_shapes_shapes_echo_color(
    test_shapes_shapes_color_t c
);
test_shapes_shapes_perms_t test_shapes_shapes_echo_perms(
    test_shapes_shapes_perms_t p
);
void test_shapes_shapes_echo_u32s(
    test_shapes_shapes_list_u32_t *xs,
    test_shapes_shapes_list_u32_t *ret
);
void test_shapes_shapes_echo_opt_u32s(
    test_shapes_shapes_list_opt_u32_t *xs,
    test_shapes_shapes_list_opt_u32_t *ret
);
void test_shapes_shapes_echo_points(
    test_shapes_shapes_list_point_t *ps,
    test_shapes_shapes_list_point_t *ret
);
void test_shapes_shapes_echo_strings(
    test_shapes_shapes_list_string_t *ss,
    test_shapes_shapes_list_string_t *ret
);
void test_shapes_shapes_echo_line(
    test_shapes_shapes_line_t *l,
    test_shapes_shapes_line_t *ret
);
void test_shapes_shapes_echo_syn_list(
    test_shapes_shapes_list_syn_t *vs,
    test_shapes_shapes_syn_t *ret
);

#endif
