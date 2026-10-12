"""v0.3 §C2 probe — use imports across interfaces."""
import os
import sys

work = os.environ["V03_USE_IMPORTS_WORK_DIR"]
sys.path.insert(0, work)

import _cpython_ext_v03_use_imports_cap as _cap

RED, GREEN, BLUE = 0, 1, 2

# Encoded as (color << 16) | (y << 8) | x
assert _cap.drawer_draw({"x": 1, "y": 2}, RED) == (0 << 16) | (2 << 8) | 1
assert _cap.drawer_draw({"x": 10, "y": 20}, GREEN) == (1 << 16) | (20 << 8) | 10
assert _cap.drawer_draw({"x": 50, "y": 60}, BLUE) == (2 << 16) | (60 << 8) | 50

print("V03_USE_IMPORTS_PROBE_OK")
