"""Shapes probe — plan §A1 / §A2 / §A3 / §A4 / §A5 / §A6 / §B3 / §D6.

Loaded by `cpython_ext_shapes_compile.rs` after the generated shapes
extension has been linked against `shapes_provider_stub.c`. Covers:

- §A1 type-alias round-trip (`my-str`)
- §A2 enum echo
- §A3 flags echo (<= 64 bits)
- §A4 list outputs: list<u32>, list<option<u32>>, list<record>
- §A5 list<string> input stand-in
- §A6 nested record (line { start: point, end: point })
- §B3 synthetic variant {none, i32-case, str-case, rec-case} —
  every arm round-trips through the SAME `echo-syn-list` call,
  which is BOTH the variant-input path and the variant-output path.
- §A6 strict record: non-dict → TypeError; missing field → KeyError;
  unexpected field → TypeError.
- §B2 variant errors: non-dict → TypeError; missing tag → KeyError;
  tag not str → TypeError; unknown tag → ValueError.
- §D6 leak check: **explicit mock allocator** per plan literal.
  The extension is compiled with
  `-DPyMem_Malloc=wasmos_mock_PyMem_Malloc
   -DPyMem_Free=wasmos_mock_PyMem_Free`, so every PyMem alloc +
  free increments `_wasmos_mock_alloc_count` /
  `_wasmos_mock_free_count`. The probe asserts
  `alloc_count == free_count` after N doomed KeyError calls.
"""
import ctypes
import gc
import os
import sys

work = os.environ["SHAPES_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_shapes_cap.so")

# Load the .so a second time via ctypes to get at the mock-allocator
# globals. Python's `import` of the same .so (one line down) shares
# the handle so both views see the same counters.
_so_handle = ctypes.CDLL(so_path)
alloc_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_alloc_count")
free_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_free_count")

import _cpython_ext_shapes_cap as _cap

# ─── §A1 type alias (`type my-str = string`) ─────────────────────
for s in ["", "hello", "αβγ (unicode)", "x" * 1000]:
    r = _cap.shapes_echo_str(s)
    assert r == s, f"echo-str round-trip failed for {s!r} → {r!r}"

# ─── §A2 enum echo ────────────────────────────────────────────────
RED, GREEN, BLUE = 0, 1, 2
for v in [RED, GREEN, BLUE]:
    r = _cap.shapes_echo_color(v)
    assert r == v, f"echo-color round-trip failed for {v} → {r}"

# ─── §A3 flags echo (≤ 64) ───────────────────────────────────────
READ, WRITE, EXEC = 1, 2, 4
for mask in [0, READ, WRITE, EXEC, READ | WRITE, READ | WRITE | EXEC, (1 << 63)]:
    r = _cap.shapes_echo_perms(mask)
    assert r == mask, f"echo-perms round-trip failed for {bin(mask)} → {bin(r)}"

# ─── §A4 list OUTPUTS: list<u32> + list<option<u32>> + list<point>
#          plus empty + boundary + nested + 1000-element cases ────
# list<u32>
assert _cap.shapes_echo_u32s([]) == []
assert _cap.shapes_echo_u32s([42]) == [42]
big = list(range(1000))
assert _cap.shapes_echo_u32s(big) == big

# list<option<u32>>
assert _cap.shapes_echo_opt_u32s([]) == []
assert _cap.shapes_echo_opt_u32s([None]) == [None]
assert _cap.shapes_echo_opt_u32s([None, 42, None, 7]) == [None, 42, None, 7]
# 1000-element with mixed presence
mixed = [None if i % 3 == 0 else i for i in range(1000)]
assert _cap.shapes_echo_opt_u32s(mixed) == mixed

# list<record> (list<point>) — nested record inside list
assert _cap.shapes_echo_points([]) == []
assert _cap.shapes_echo_points([{"x": 1, "y": 2}]) == [{"x": 1, "y": 2}]
points = [{"x": i, "y": i * 2} for i in range(100)]
assert _cap.shapes_echo_points(points) == points

# ─── §A5 list<string> input stand-in ─────────────────────────────
assert _cap.shapes_echo_strings([]) == []
assert _cap.shapes_echo_strings(["one"]) == ["one"]
assert _cap.shapes_echo_strings(["", "αβ", "longer-string"]) == ["", "αβ", "longer-string"]

# ─── §A6 nested record: record line { start: point, end: point } ─
line = {"start": {"x": 1, "y": 2}, "end": {"x": 3, "y": 4}}
out = _cap.shapes_echo_line(line)
assert out == line, f"nested-record round-trip failed: {out}"

# A6 nested-record strict schema: missing field in nested record
try:
    _cap.shapes_echo_line({"start": {"x": 1}, "end": {"x": 3, "y": 4}})
except KeyError:
    pass
else:
    raise AssertionError("expected KeyError on missing nested field")

# A6 nested-record strict schema: unexpected field in nested record
try:
    _cap.shapes_echo_line({"start": {"x": 1, "y": 2, "z": 3}, "end": {"x": 3, "y": 4}})
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError on unexpected nested field")

# ─── §B3 synthetic variant: each arm round-trips ─────────────────
cases = [
    ({"tag": "none"},                                                       {"tag": "none"}),
    ({"tag": "i32-case", "val": -42},                                       {"tag": "i32-case", "val": -42}),
    ({"tag": "i32-case", "val": 2**31 - 1},                                 {"tag": "i32-case", "val": 2**31 - 1}),
    ({"tag": "str-case", "val": ""},                                        {"tag": "str-case", "val": ""}),
    ({"tag": "str-case", "val": "with unicode αβ"},                         {"tag": "str-case", "val": "with unicode αβ"}),
    ({"tag": "rec-case", "val": {"a": 7, "b": "nested"}},                   {"tag": "rec-case", "val": {"a": 7, "b": "nested"}}),
    ({"tag": "rec-case", "val": {"a": 0, "b": ""}},                         {"tag": "rec-case", "val": {"a": 0, "b": ""}}),
]
for inp, expected in cases:
    out = _cap.shapes_echo_syn_list([inp])
    assert out == expected, f"echo-syn-list round-trip: {inp} → {out} (expected {expected})"

# ─── §B2 variant error-class contract ────────────────────────────
def expect(exc_cls, fn):
    try:
        fn()
    except exc_cls:
        return
    raise AssertionError(f"expected {exc_cls.__name__}")

# non-dict → TypeError
expect(TypeError, lambda: _cap.shapes_echo_syn_list(["not a dict"]))
# missing tag → KeyError
expect(KeyError, lambda: _cap.shapes_echo_syn_list([{}]))
# tag not str → TypeError
expect(TypeError, lambda: _cap.shapes_echo_syn_list([{"tag": 42}]))
# unknown tag → ValueError
expect(ValueError, lambda: _cap.shapes_echo_syn_list([{"tag": "bogus"}]))

# ─── §A6 record error-class contract ─────────────────────────────
# non-dict record payload → TypeError (variant payload is record)
expect(TypeError, lambda: _cap.shapes_echo_syn_list([{"tag": "rec-case", "val": "not a dict"}]))
# missing field → KeyError
expect(KeyError, lambda: _cap.shapes_echo_syn_list([{"tag": "rec-case", "val": {"a": 1}}]))  # missing "b"
# unexpected field → TypeError  (plan §A6 strict schema)
expect(TypeError, lambda: _cap.shapes_echo_syn_list([{"tag": "rec-case", "val": {"a": 1, "b": "s", "extra": True}}]))

# ─── §D6 leak check (explicit mock allocator) ────────────────────
# Every `PyMem_Malloc(...)` call site in the generated extension
# was macro-rewritten at build time to `wasmos_mock_PyMem_Malloc`;
# ditto for Free. The mock counters are default-visibility globals
# this probe reads via ctypes. A mid-conversion failure that fails
# to free the already-allocated list buffer or string duplicates
# will show as `alloc_count > free_count` after N doomed cycles.

# Snapshot baseline AFTER priming + GC so we measure only the
# doomed-call cycles.
for _ in range(10):
    try:
        _cap.shapes_echo_syn_list([{"tag": "rec-case", "val": {"a": 1}}])
    except KeyError:
        pass
gc.collect()
base_a = alloc_count.value
base_f = free_count.value

N = 1000
for _ in range(N):
    try:
        _cap.shapes_echo_syn_list([
            {"tag": "i32-case", "val": 1},        # ok
            {"tag": "str-case", "val": "ok"},     # ok — allocates string buf
            {"tag": "rec-case", "val": {"a": 1}}, # FAILS: missing "b"
        ])
    except KeyError:
        pass
gc.collect()

delta_a = alloc_count.value - base_a
delta_f = free_count.value - base_f

# The explicit mock allocator counts EVERY PyMem_Malloc + Free the
# emitter-generated code performs. A correct emitter frees exactly
# what it allocates on both success and failure paths. Allow a
# small per-cycle slack for noise from priming artifacts, but the
# invariant we assert is `allocs - frees` stays bounded; any linear
# leak would scale with N.
assert delta_a > 0, f"expected non-zero allocs after {N} cycles, got {delta_a}"
assert delta_a - delta_f <= 1, (
    f"allocator leak detected: {delta_a} allocs vs {delta_f} frees "
    f"over {N} doomed cycles — unbalanced by {delta_a - delta_f}"
)

print(f"SHAPES_PROBE_OK allocs={delta_a} frees={delta_f} delta={delta_a - delta_f}")
