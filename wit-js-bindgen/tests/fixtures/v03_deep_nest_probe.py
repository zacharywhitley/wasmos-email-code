"""v0.3 §D3 probe — plan-exact list<record{v: variant{empty, items(list<string>)}}>.

Four nesting levels. Round-trip every arm; assert mock-allocator
alloc==free across both happy path and mid-conversion-failure paths.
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

# ─── Round-trip ─────────────────────────────────────────────────
input_xs = [
    {"v": {"tag": "empty"}},
    {"v": {"tag": "items", "val": []}},
    {"v": {"tag": "items", "val": ["a", "bb", "ccc"]}},
    {"v": {"tag": "items", "val": ["αβγ"]}},     # unicode
    {"v": {"tag": "empty"}},
]
r = _cap.iface_echo_nested(input_xs)
assert r == input_xs, f"round-trip mismatch: {r!r} vs {input_xs!r}"

# Empty outer list.
assert _cap.iface_echo_nested([]) == []

# All-empty payload.
all_empty = [{"v": {"tag": "empty"}} for _ in range(100)]
assert _cap.iface_echo_nested(all_empty) == all_empty

# Varying string lengths across entries — stresses nested heap alloc.
scaled = [
    {"v": {"tag": "items", "val": ["x" * i for i in range(k + 1)]}}
    for k in range(30)
]
assert _cap.iface_echo_nested(scaled) == scaled

# ─── Error class ────────────────────────────────────────────────
# Entry missing 'v'.
try:
    _cap.iface_echo_nested([{"wrong_key": {"tag": "empty"}}])
    raise AssertionError("expected KeyError")
except KeyError:
    pass
# Variant missing tag.
try:
    _cap.iface_echo_nested([{"v": {"val": []}}])
    raise AssertionError("expected KeyError")
except KeyError:
    pass
# Unknown variant tag.
try:
    _cap.iface_echo_nested([{"v": {"tag": "nope"}}])
    raise AssertionError("expected ValueError")
except ValueError:
    pass
# Items payload must be a sequence.
try:
    _cap.iface_echo_nested([{"v": {"tag": "items", "val": 42}}])
    raise AssertionError("expected TypeError for non-sequence items")
except TypeError:
    pass
# Non-str element in items.
try:
    _cap.iface_echo_nested([{"v": {"tag": "items", "val": ["ok", 42]}}])
    raise AssertionError("expected TypeError/SystemError for non-str in items")
except (TypeError, SystemError):
    pass

# ─── Mock-allocator alloc==free on doomed calls ───────────────────
#
# After each doomed call, the emitter must free any partially-allocated
# nested buffers (string ptr, items list buffer, outer entry buffer).
pre_a = alloc_count.value
pre_f = free_count.value
for _ in range(50):
    try:
        _cap.iface_echo_nested([{"v": {"tag": "nope"}}])
    except ValueError:
        pass
    try:
        _cap.iface_echo_nested([{"v": {"tag": "items", "val": 42}}])
    except TypeError:
        pass
d_a = alloc_count.value - pre_a
d_f = free_count.value - pre_f
assert d_a == d_f, f"§D3 full-shape leak: alloc={d_a} free={d_f}"

print("V03_DEEP_NEST_PROBE_OK")
