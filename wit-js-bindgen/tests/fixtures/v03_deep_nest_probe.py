"""v0.3 §D3 probe — list<record { v: variant }>.

Exercises variant-as-record-field inside a list element (new §D3
capability) across the three variant arms: unit, primitive-payload,
heap-string-payload. Mock-allocator invariant stays balanced.
"""
import ctypes
import os
import sys

work = os.environ["V03_DEEP_NEST_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_v03_deep_nest_cap.so")

_so_handle = ctypes.CDLL(so_path)
alloc_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_alloc_count")
free_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_free_count")

import _cpython_ext_v03_deep_nest_cap as _cap

# Three entries, each with a different variant arm.
input_xs = [
    {"v": {"tag": "empty"}},
    {"v": {"tag": "i32-case", "val": 42}},
    {"v": {"tag": "str-case", "val": "hello"}},
]
r = _cap.iface_echo_nested(input_xs)
assert r == input_xs, f"round-trip mismatch: {r!r} vs {input_xs!r}"

# Empty list.
assert _cap.iface_echo_nested([]) == []

# All-empty list.
all_empty = [{"v": {"tag": "empty"}} for _ in range(100)]
assert _cap.iface_echo_nested(all_empty) == all_empty

# All-string list with varying lengths — stresses heap allocation.
all_str = [{"v": {"tag": "str-case", "val": "x" * i}} for i in range(50)]
assert _cap.iface_echo_nested(all_str) == all_str

# ─── Error class ────────────────────────────────────────────────
# Element not a record (missing 'v')
try:
    _cap.iface_echo_nested([{"wrong_key": {"tag": "empty"}}])
    raise AssertionError("expected KeyError")
except KeyError:
    pass
# Variant missing tag
try:
    _cap.iface_echo_nested([{"v": {"val": 1}}])
    raise AssertionError("expected KeyError")
except KeyError:
    pass
# Unknown variant tag
try:
    _cap.iface_echo_nested([{"v": {"tag": "nope"}}])
    raise AssertionError("expected ValueError")
except ValueError:
    pass

# ─── Allocator invariant: alloc == free after doomed calls ───
pre_a = alloc_count.value
pre_f = free_count.value
for _ in range(50):
    try:
        _cap.iface_echo_nested([{"v": {"tag": "nope"}}])
    except ValueError:
        pass
d_a = alloc_count.value - pre_a
d_f = free_count.value - pre_f
# The variant-unknown error happens before any string allocation;
# this invariant is a floor — leaks would show alloc > free.
assert d_a == d_f, f"§D3 leak: alloc={d_a} free={d_f}"

print("V03_DEEP_NEST_PROBE_OK")
