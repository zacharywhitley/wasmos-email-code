"""v0.3 §C1 probe — multi-interface world.

Both interfaces' methods are exposed as module-level functions with
`<iface>_<name>` prefixes. No collisions.
"""
import os
import sys

work = os.environ["V03_MULTI_IFACE_WORK_DIR"]
sys.path.insert(0, work)

import _cpython_ext_v03_multi_iface_cap as _cap

# alpha.greet
assert _cap.alpha_greet("world") == "Hello, world"
assert _cap.alpha_greet("") == "Hello, "

# beta.length
assert _cap.beta_length("") == 0
assert _cap.beta_length("hello") == 5
assert _cap.beta_length("αβ") == 4

# No cross-prefix pollution.
assert not hasattr(_cap, "greet"), "unprefixed greet leaked"
assert not hasattr(_cap, "length"), "unprefixed length leaked"

print("V03_MULTI_IFACE_PROBE_OK")
