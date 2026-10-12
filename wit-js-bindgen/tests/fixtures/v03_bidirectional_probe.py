"""v0.3 §C3 probe — bidirectional types.

Each type is marshalled both ways through methods on the same iface.
"""
import os
import sys

work = os.environ["V03_BIDIRECTIONAL_WORK_DIR"]
sys.path.insert(0, work)

import _cpython_ext_v03_bidirectional_cap as _cap

RED, GREEN, BLUE = 0, 1, 2

# color — pick returns, use consumes
picked = _cap.iface_pick_color()
assert picked == GREEN
assert _cap.iface_use_color(picked) == GREEN
assert _cap.iface_use_color(RED) == 0
assert _cap.iface_use_color(BLUE) == 2

# point — make returns, sum consumes
p = _cap.iface_make_point(3, 4)
assert p == {"x": 3, "y": 4}
assert _cap.iface_sum_point(p) == 7
assert _cap.iface_sum_point({"x": 10, "y": 20}) == 30

print("V03_BIDIRECTIONAL_PROBE_OK")
