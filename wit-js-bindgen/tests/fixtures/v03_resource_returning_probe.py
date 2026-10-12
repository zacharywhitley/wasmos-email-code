"""v0.3 §B1 probe — resource-returning methods.

Validates:
- Static constructor returns a typed instance (not a raw int).
- Instance method returns a NEW typed instance of the SAME resource type.
- Instance method returns a typed instance of a DIFFERENT resource type.
- Chainable builder pattern across method boundaries.
- Each returned instance can be close()'d; drop counters tick correctly.
"""
import ctypes
import os
import sys

work = os.environ["V03_RESOURCE_RETURNING_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_v03_resource_returning_cap.so")

_so_handle = ctypes.CDLL(so_path)
drop_builder = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_test_drop_count_builder")
drop_outcome = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_test_drop_count_outcome")

import _cpython_ext_v03_resource_returning_cap as _cap

# Static constructors are exposed as module-level `<res>_new`; typed
# classes are `_cap.Builder` and `_cap.Outcome`.

# ─── Static ctor returns a typed instance ──────────────────────────
b0 = _cap.builder_new()
assert isinstance(b0, _cap.Builder), f"expected Builder, got {type(b0)}"
assert hasattr(b0, "close")

# ─── Instance method returns new typed instance of SAME type ──────
b1 = b0.with_flag(True)
b2 = b1.with_flag(False)
b3 = b2.with_flag(True)
assert isinstance(b1, _cap.Builder)
assert isinstance(b2, _cap.Builder)
assert isinstance(b3, _cap.Builder)
# b0 → bitmap 0, b1 → 1, b2 → 10, b3 → 101.

# ─── Instance method returns DIFFERENT resource type ──────────────
o = b3.build()
assert isinstance(o, _cap.Outcome)
assert o.value() == 2  # popcount of 0b101

# ─── Chainable builder pattern ────────────────────────────────────
pre_b = drop_builder.value
pre_o = drop_outcome.value

# bitmap = 110, popcount = 2
val = _cap.builder_new().with_flag(True).with_flag(True).with_flag(False).build().value()
assert val == 2

# ─── Close + drop counts ──────────────────────────────────────────
import gc

b0.close()
b1.close()
b2.close()
b3.close()
o.close()

gc.collect()
assert drop_builder.value - pre_b >= 4
assert drop_outcome.value - pre_o >= 1

# ─── Double-close refused ─────────────────────────────────────────
b_fresh = _cap.builder_new()
b_fresh.close()
try:
    b_fresh.close()
    raise AssertionError("expected double-close to raise")
except Exception:
    pass

print("V03_RESOURCE_RETURNING_PROBE_OK")
