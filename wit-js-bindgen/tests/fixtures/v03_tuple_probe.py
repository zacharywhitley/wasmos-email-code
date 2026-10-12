"""v0.3 §A2 probe — tuple<...> at various arities."""
import ctypes
import os
import sys

work = os.environ["V03_TUPLE_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_v03_tuple_cap.so")

_so_handle = ctypes.CDLL(so_path)
alloc_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_alloc_count")
free_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_free_count")

import _cpython_ext_v03_tuple_cap as _cap

# ─── tuple<u32, string> round-trip ────────────────────────────────
assert _cap.iface_echo_pair((1, "x")) == (1, "x")
assert _cap.iface_echo_pair((0, "")) == (0, "")
assert _cap.iface_echo_pair((42, "hello")) == (42, "hello")

# ─── tuple<u8, u8, u8, u8> (ipv4) ─────────────────────────────────
assert _cap.iface_ipv4((127, 0, 0, 1)) == (127, 0, 0, 1)
assert _cap.iface_ipv4((255, 255, 255, 255)) == (255, 255, 255, 255)

# ─── nested tuple<u32, tuple<string, bool>> ───────────────────────
assert _cap.iface_nested((7, ("a", True))) == (7, ("a", True))
assert _cap.iface_nested((0, ("", False))) == (0, ("", False))

# ─── Error class ─────────────────────────────────────────────────
# Wrong arity → TypeError
try:
    _cap.iface_echo_pair((1,))
    raise AssertionError("expected TypeError for 1-tuple")
except TypeError:
    pass
try:
    _cap.iface_echo_pair((1, "x", 3))
    raise AssertionError("expected TypeError for 3-tuple")
except TypeError:
    pass
# Non-tuple → TypeError
try:
    _cap.iface_echo_pair([1, "x"])
    raise AssertionError("expected TypeError for list")
except TypeError:
    pass
# Wrong element type → TypeError (propagated from scalar conversion)
try:
    _cap.iface_echo_pair(("not-u32", "x"))
    raise AssertionError("expected TypeError for wrong-type element")
except (TypeError, OverflowError):
    pass
# Nested arity mismatch
try:
    _cap.iface_nested((7, ("only-one",)))
    raise AssertionError("expected TypeError for nested arity mismatch")
except TypeError:
    pass

# ─── Leak check — 50 doomed-TypeError calls ──────────────────────
pre_alloc = alloc_count.value
pre_free = free_count.value
for _ in range(50):
    try:
        _cap.iface_echo_pair([1, "x"])  # non-tuple, bails before alloc
    except TypeError:
        pass
    try:
        _cap.iface_echo_pair((1,))      # arity, bails before alloc
    except TypeError:
        pass
delta_alloc = alloc_count.value - pre_alloc
delta_free = free_count.value - pre_free
assert delta_alloc == delta_free, (
    f"tuple §A2 leak: alloc={delta_alloc} free={delta_free}"
)

print("V03_TUPLE_PROBE_OK")
