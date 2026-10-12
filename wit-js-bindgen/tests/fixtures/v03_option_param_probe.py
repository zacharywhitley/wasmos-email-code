"""v0.3 §A3 probe — option<T> as parameter."""
import ctypes
import os
import sys

work = os.environ["V03_OPTION_PARAM_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_v03_option_param_cap.so")

_so_handle = ctypes.CDLL(so_path)
alloc_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_alloc_count")
free_count = ctypes.c_uint64.in_dll(_so_handle, "_wasmos_mock_free_count")

import _cpython_ext_v03_option_param_cap as _cap

# option<u32>
assert _cap.iface_u32_is_some(None) == 0
assert _cap.iface_u32_is_some(42) == 1
assert _cap.iface_u32_is_some(0) == 1
assert _cap.iface_u32_val_x2(None) == 0
assert _cap.iface_u32_val_x2(21) == 42

# option<record>
assert _cap.iface_rec_sum(None) == 0
assert _cap.iface_rec_sum({"x": 3, "y": 4}) == 7
# Strict schema (inherited from record marshal):
try:
    _cap.iface_rec_sum({"x": 3})
    raise AssertionError("expected KeyError for missing field")
except KeyError:
    pass
try:
    _cap.iface_rec_sum({"x": 3, "y": 4, "z": 5})
    raise AssertionError("expected TypeError for extra field")
except TypeError:
    pass
try:
    _cap.iface_rec_sum("not a dict")
    raise AssertionError("expected TypeError for non-dict")
except TypeError:
    pass

# option<string>
assert _cap.iface_str_len_or_sentinel(None) == 999
assert _cap.iface_str_len_or_sentinel("") == 0
assert _cap.iface_str_len_or_sentinel("hello") == 5
# Unicode byte-length (UTF-8).
assert _cap.iface_str_len_or_sentinel("αβ") == 4

# Leak-check — 50 doomed-TypeError calls should produce zero net
# allocation (we bail before PyMem_Malloc).
pre_alloc = alloc_count.value
pre_free = free_count.value
for _ in range(50):
    try:
        _cap.iface_rec_sum("not a dict")
    except TypeError:
        pass
delta_alloc = alloc_count.value - pre_alloc
delta_free = free_count.value - pre_free
assert delta_alloc == delta_free, (
    f"option-param §A3 leak: alloc={delta_alloc} free={delta_free}"
)

print("V03_OPTION_PARAM_PROBE_OK")
