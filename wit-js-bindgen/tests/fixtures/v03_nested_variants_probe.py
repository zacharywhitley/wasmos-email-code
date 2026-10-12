"""v0.3 §D2 probe — nested variants.

The outer variant arm `y(inner)` embeds another variant. Each shape
round-trips: input dict shape `{"tag": "<case>", "val": <payload>}`
with nested dicts for nested variant payloads.
"""
import ctypes
import os
import sys

work = os.environ["V03_NESTED_VARIANTS_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_v03_nested_variants_cap.so")

_so_handle = ctypes.CDLL(so_path)
alloc_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_alloc_count")
free_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_free_count")

import _cpython_ext_v03_nested_variants_cap as _cap

# x — no payload
r = _cap.iface_echo_outer({"tag": "x"})
assert r == {"tag": "x"}, f"got {r!r}"

# z("hello") — string payload
r = _cap.iface_echo_outer({"tag": "z", "val": "hello"})
assert r == {"tag": "z", "val": "hello"}, f"got {r!r}"

# y({tag: a}) — inner is `a` with no payload
r = _cap.iface_echo_outer({"tag": "y", "val": {"tag": "a"}})
assert r == {"tag": "y", "val": {"tag": "a"}}, f"got {r!r}"

# y({tag: b, val: 42}) — inner is `b(u32)`
r = _cap.iface_echo_outer({"tag": "y", "val": {"tag": "b", "val": 42}})
assert r == {"tag": "y", "val": {"tag": "b", "val": 42}}, f"got {r!r}"

# ─── Error class ────────────────────────────────────────────────
# Non-dict → TypeError
try:
    _cap.iface_echo_outer("not a dict")
    raise AssertionError("expected TypeError")
except TypeError:
    pass

# Missing tag → KeyError
try:
    _cap.iface_echo_outer({"val": 1})
    raise AssertionError("expected KeyError")
except KeyError:
    pass

# Unknown outer tag → ValueError
try:
    _cap.iface_echo_outer({"tag": "nope"})
    raise AssertionError("expected ValueError")
except ValueError:
    pass

# Unknown inner tag → ValueError (bubbles out from nested variant)
try:
    _cap.iface_echo_outer({"tag": "y", "val": {"tag": "nope"}})
    raise AssertionError("expected ValueError for nested unknown tag")
except ValueError:
    pass

# Nested missing tag → KeyError
try:
    _cap.iface_echo_outer({"tag": "y", "val": {"val": 1}})
    raise AssertionError("expected KeyError for nested missing tag")
except KeyError:
    pass

# ─── Mock-allocator leak check ─────────────────────────────────
pre_alloc = alloc_count.value
pre_free = free_count.value
for _ in range(50):
    try:
        _cap.iface_echo_outer({"tag": "nope"})
    except ValueError:
        pass
    try:
        _cap.iface_echo_outer({"tag": "y", "val": {"tag": "nope"}})
    except ValueError:
        pass
delta_alloc = alloc_count.value - pre_alloc
delta_free = free_count.value - pre_free
assert delta_alloc == delta_free, (
    f"nested variant §D2 leak: alloc={delta_alloc} free={delta_free}"
)

print("V03_NESTED_VARIANTS_PROBE_OK")
