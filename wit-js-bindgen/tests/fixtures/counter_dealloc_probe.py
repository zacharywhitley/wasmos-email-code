"""Counter-fixture dealloc probe — plan §Checkpoint-C §C6.

Loaded by `cpython_ext_counter_dealloc.rs` after the generated
counter extension has been built against the stub provider. Reads
the stub's `_wasmos_test_drop_count_counter` / `_wasmos_test_live_
count_counter` globals via ctypes and asserts tp_dealloc fires
exactly once per owned instance.
"""
import ctypes
import gc
import os
import sys

work = os.environ["COUNTER_WORK_DIR"]
sys.path.insert(0, work)
so_path = os.path.join(work, "_cpython_ext_counter_cap.so")

# Load the .so a second time via ctypes to get at the globals.
# Python's import of the same .so (one line down) shares the handle
# with the ctypes CDLL since both resolve to the same libdl entry.
so = ctypes.CDLL(so_path)
drop_count = ctypes.c_uint64.in_dll(so, "_wasmos_test_drop_count_counter")
live_count = ctypes.c_uint64.in_dll(so, "_wasmos_test_live_count_counter")

import _cpython_ext_counter_cap as _cap

# ─── Baseline ────────────────────────────────────────────────────
assert drop_count.value == 0
assert live_count.value == 0
assert isinstance(_cap.Counter, type)

# ─── Direct construction forbidden ───────────────────────────────
try:
    _cap.Counter()
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError on direct Counter()")

# ─── tp_dealloc drops EXACTLY once (plan §C6) ────────────────────
c = _cap.counter_new()
assert isinstance(c, _cap.Counter)
assert c.owned is True
assert c.closed is False
assert live_count.value == 1
assert drop_count.value == 0

del c
gc.collect()

assert drop_count.value == 1, f"expected drop_count=1, got {drop_count.value}"
assert live_count.value == 0, f"expected live_count=0, got {live_count.value}"

# ─── close() drops exactly once; subsequent del is no-op ─────────
c2 = _cap.counter_new()
assert live_count.value == 1
c2.close()
assert drop_count.value == 2, f"expected 2 after close, got {drop_count.value}"
assert live_count.value == 0
# close() is idempotent
c2.close()
assert drop_count.value == 2, "close() must be idempotent"
del c2
gc.collect()
# tp_dealloc must NOT drop again when _closed=1
assert drop_count.value == 2, f"dealloc after close double-dropped: {drop_count.value}"

# ─── with-statement releases ─────────────────────────────────────
with _cap.counter_new() as c3:
    assert live_count.value == 1
    c3.increment()
    assert c3.value() == 42
assert drop_count.value == 3
assert live_count.value == 0

# ─── Use-after-close rejected; no additional drop ────────────────
c4 = _cap.counter_new()
c4.close()
assert drop_count.value == 4
try:
    c4.increment()
except _cap.Error:
    pass
else:
    raise AssertionError("expected _cap.Error after close")
try:
    c4.value()
except _cap.Error:
    pass
else:
    raise AssertionError("expected _cap.Error on value() after close")
assert drop_count.value == 4

# ─── Many open+del cycles — no leak, no double-drop ──────────────
N = 100
baseline = drop_count.value
for _ in range(N):
    x = _cap.counter_new()
    del x
gc.collect()
assert drop_count.value == baseline + N, (
    f"expected +{N} drops, got +{drop_count.value - baseline}"
)
assert live_count.value == 0

# ─── Plan §D6 "resource type-mismatch at call site" ─────────────
# A second resource `Token` lives in the counter WIT precisely so
# this bullet has an executed cross-type assertion. Passing a
# `_cap.Token` instance where a `_cap.Counter` is expected must
# raise TypeError at `_cap_extract_handle` BEFORE any host call
# runs — the drop counter must NOT advance.
assert isinstance(_cap.Token, type)
tok = _cap.token_new()
assert isinstance(tok, _cap.Token)
baseline_cross = drop_count.value
try:
    _cap.counter_into_value(tok)   # expects own<counter>, got Token
except TypeError:
    pass
else:
    raise AssertionError("expected TypeError on cross-type arg")
assert drop_count.value == baseline_cross, (
    "cross-type rejection should fire BEFORE host dispatch; "
    "drop counter must not advance"
)
tok.close()

# ─── Plan §C6 method_takes_own: own<T> transfer semantics ───────
# The WIT: `into-value: static func(c: counter) -> u32`. Caller
# passes a typed Counter instance; emitter marks `_closed=1` after
# the call (consume_own=1 in _cap_extract_handle), and the stub
# provider's drop counter advances exactly once per transfer.
baseline = drop_count.value
c6 = _cap.counter_new()
assert live_count.value == 1
assert c6.closed is False
v = _cap.counter_into_value(c6)
assert v == 777
assert drop_count.value == baseline + 1, (
    f"expected +1 drop after own<T> transfer, got +{drop_count.value - baseline}"
)
assert c6.closed is True, (
    "Python instance should be _closed after passing as own<T> arg"
)
assert live_count.value == 0

# Subsequent method call on the consumed instance must raise.
try:
    c6.increment()
except _cap.Error:
    pass
else:
    raise AssertionError("expected _cap.Error after ownership transfer")

# `del c6` after transfer must NOT drop again — tp_dealloc sees
# _closed==1 and skips.
baseline2 = drop_count.value
del c6
gc.collect()
assert drop_count.value == baseline2, (
    "tp_dealloc double-dropped after ownership transfer"
)

# ─── Introspection fields ────────────────────────────────────────
c5 = _cap.counter_new()
assert isinstance(c5.handle, int)
assert c5.owned is True
assert c5.closed is False
c5.close()
assert c5.closed is True
del c5

print(f"COUNTER_DEALLOC_OK drop_count={drop_count.value} live_count={live_count.value}")
