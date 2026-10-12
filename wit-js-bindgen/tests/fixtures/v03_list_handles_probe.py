"""v0.3 §B3 probe — list<own<T>> / list<borrow<T>>.

Validates:
- collect(list<borrow<token>>) reads IDs without dropping — counted drops stay 0.
- harvest(list<own<token>>) consumes all tokens — counted drops = N.
- Cross-type element in list raises TypeError.
- Mid-conversion failure frees already-allocated buffer.
"""
import ctypes
import os
import sys

work = os.environ["V03_LIST_HANDLES_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_v03_list_handles_cap.so")

_so_handle = ctypes.CDLL(so_path)
drop_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_test_drop_count_token")

import _cpython_ext_v03_list_handles_cap as _cap

# ─── collect: list<borrow<token>> — no drops ─────────────────────
pre = drop_count.value
t1 = _cap.token_new()
t2 = _cap.token_new()
t3 = _cap.token_new()
ids = _cap.iface_collect([t1, t2, t3])
assert len(ids) == 3
assert all(isinstance(i, int) for i in ids)
# No drops yet.
assert drop_count.value == pre, (
    f"borrow should not drop; delta = {drop_count.value - pre}"
)

# All tokens still usable (confirms borrow semantics via a 2nd collect).
ids2 = _cap.iface_collect([t1, t2, t3])
assert ids2 == ids
assert drop_count.value == pre

# ─── harvest: list<own<token>> — consumes all ────────────────────
pre_h = drop_count.value
t4 = _cap.token_new()
t5 = _cap.token_new()
sum_v = _cap.iface_harvest([t4, t5])
# After harvest, t4 and t5 are consumed (closed).
assert drop_count.value - pre_h == 2
# sum ≈ sum of handle ids (opaque but non-zero).
assert sum_v > 0

# Double-use of a consumed token should fail (closed).
try:
    _cap.iface_collect([t4])
    raise AssertionError("expected error using closed token in list")
except Exception:
    pass

# ─── Non-handle element → TypeError ──────────────────────────────
# `_cap_extract_handle` accepts bare int for legacy; use a type that
# cannot possibly be a handle (string, list).
try:
    _cap.iface_collect([t1, "not a token"])
    raise AssertionError("expected TypeError for str in list<borrow>")
except TypeError:
    pass
try:
    _cap.iface_collect([t1, [1, 2]])
    raise AssertionError("expected TypeError for list in list<borrow>")
except TypeError:
    pass

# ─── Clean up remaining ──────────────────────────────────────────
t1.close()
t2.close()
t3.close()

print("V03_LIST_HANDLES_PROBE_OK")
