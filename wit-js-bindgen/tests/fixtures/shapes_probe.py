"""Shapes probe — plan §A1 / §A2 / §A3 / §B3 / §D6.

Loaded by `cpython_ext_shapes_compile.rs` after the generated shapes
extension has been linked against `shapes_provider_stub.c`. Covers:

- §A1 type-alias round-trip (`my-str`)
- §A2 enum echo
- §A3 flags echo (<= 64 bits)
- §B3 synthetic variant {none, i32-case, str-case, rec-case} —
  every arm round-trips through the SAME `echo-syn-list` call,
  which is BOTH the variant-input path and the variant-output path.
- §A6 strict record: non-dict → TypeError; missing field → KeyError;
  unexpected field → TypeError.
- §B2 variant errors: non-dict → TypeError; missing tag → KeyError;
  tag not str → TypeError; unknown tag → ValueError.
- §D6 leak check: tracemalloc shows no net growth after N doomed
  variant-conversion failures.
"""
import ctypes
import gc
import os
import sys
import tracemalloc

work = os.environ["SHAPES_WORK_DIR"]
sys.path.insert(0, work)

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

# ─── §D6 leak check (tracemalloc) ───────────────────────────────
# tracemalloc hooks PyMem_Malloc / PyMem_Free globally. If a
# mid-conversion failure path leaks the already-allocated element
# buffer or the duplicated string, net allocation after N doomed
# calls will grow linearly with N.
#
# Baseline: the generated code DOES allocate the outer `list_T_t`
# buffer up-front (always len*sizeof(T)) before entering the per-
# element loop. A mid-loop failure must free that buffer. 1000
# doomed cycles with heap >= ~24 bytes/cycle would show >= 24KB
# of growth — far above the slack tolerance.
tracemalloc.start()
# Prime the pool so steady-state is reached.
for _ in range(10):
    try:
        _cap.shapes_echo_syn_list([{"tag": "rec-case", "val": {"a": 1}}])
    except KeyError:
        pass
gc.collect()
baseline = tracemalloc.get_traced_memory()[0]
N = 1000
for _ in range(N):
    try:
        _cap.shapes_echo_syn_list([
            {"tag": "i32-case", "val": 1},   # ok
            {"tag": "str-case", "val": "ok"},  # ok
            {"tag": "rec-case", "val": {"a": 1}},  # FAILS: missing "b"
        ])
    except KeyError:
        pass
gc.collect()
peak_after = tracemalloc.get_traced_memory()[0]
drift = peak_after - baseline
# Allow < 10 bytes/cycle of fuzz for interpreter bookkeeping.
# A linear leak at >= 24 bytes/cycle would show ~24000 drift here;
# we assert well below that.
assert drift < N * 10, (
    f"traced-memory drift {drift} after {N} doomed calls — "
    f"indicates a leak at ~{drift / N:.1f} bytes/cycle"
)
tracemalloc.stop()

print(f"SHAPES_PROBE_OK drift_per_cycle={drift / N:.3f}")
