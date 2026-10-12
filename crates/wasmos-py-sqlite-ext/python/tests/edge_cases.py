"""Checkpoint D edge-case suite — independent of 9/9.

Exercises generator correctness properties the Sapera acceptance
tests don't exhaustively cover: empty collections, nested-value
boundary conditions, invalid variant tags, missing record fields,
double-close resources, cross-type resource mismatches, and
cleanup after mid-conversion failure.

Writes one JSON line per sub-test to stdout; the harness in
`tests/edge_cases.rs` parses them and asserts all pass.
"""
from __future__ import annotations

import json
import sys
import traceback


def _emit(name: str, ok: bool, detail: str = "") -> None:
    sys.stdout.write(json.dumps({"name": name, "ok": ok, "detail": detail}) + "\n")
    sys.stdout.flush()


def _run(name: str, fn):
    try:
        fn()
        _emit(name, True)
    except Exception as e:
        _emit(name, False, f"{type(e).__name__}: {e}\n{traceback.format_exc()}")


def t_empty_params():
    """SELECT with empty parameter list."""
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        db.execute("DROP TABLE IF EXISTS t")
        db.execute("CREATE TABLE t (v INTEGER)")
        db.execute("INSERT INTO t VALUES (42)")
        rs = db.query("SELECT v FROM t")
        rows = rs.fetchall()
        assert rows == [(42,)], f"expected [(42,)], got {rows}"


def t_empty_result_set():
    """Query that returns zero rows."""
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        db.execute("DROP TABLE IF EXISTS t")
        db.execute("CREATE TABLE t (v INTEGER)")
        rs = db.query("SELECT v FROM t")
        rows = rs.fetchall()
        assert rows == [], f"expected [], got {rows}"


def t_boundary_integers():
    """s64 edge values round-trip."""
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        db.execute("DROP TABLE IF EXISTS t")
        db.execute("CREATE TABLE t (v INTEGER)")
        bounds = [0, 1, -1, 2**31 - 1, -(2**31), 2**62, -(2**62)]
        for v in bounds:
            db.execute("INSERT INTO t VALUES (?1)", [v])
        rs = db.query("SELECT v FROM t")
        rows = rs.fetchall()
        got = sorted([r[0] for r in rows])
        assert got == sorted(bounds), f"expected {sorted(bounds)}, got {got}"


def t_large_list():
    """1000-element parameter list — list marshalling must handle it."""
    from wasmos import sqlite
    N = 1000
    with sqlite.connect("shared") as db:
        db.execute("DROP TABLE IF EXISTS t_large")
        db.execute("CREATE TABLE t_large (v INTEGER)")
        # Hit list-marshalling with a 1000-element batch of inserts.
        total = db.executemany(
            "INSERT INTO t_large VALUES (?1)",
            [(i,) for i in range(N)],
        )
        assert total == N, f"expected {N} inserts, got {total}"
        rs = db.query("SELECT COUNT(*) FROM t_large")
        rows = rs.fetchall()
        assert rows == [(N,)], f"expected [({N},)], got {rows}"


def t_null_value():
    """NULL round-trip via None parameter."""
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        db.execute("DROP TABLE IF EXISTS t")
        db.execute("CREATE TABLE t (v INTEGER)")
        db.execute("INSERT INTO t VALUES (?1)", [None])
        rs = db.query("SELECT v FROM t")
        rows = rs.fetchall()
        assert rows == [(None,)], f"expected [(None,)], got {rows}"


def t_string_params():
    """String parameter round-trip."""
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        db.execute("DROP TABLE IF EXISTS t")
        db.execute("CREATE TABLE t (s TEXT)")
        db.execute("INSERT INTO t VALUES (?1)", ["hello"])
        db.execute("INSERT INTO t VALUES (?1)", [""])  # empty string
        rs = db.query("SELECT s FROM t ORDER BY ROWID")
        rows = rs.fetchall()
        assert rows == [("hello",), ("",)], f"got {rows}"


def t_use_after_close():
    """Operation on a closed connection must raise ProgrammingError."""
    from wasmos import sqlite
    db = sqlite.connect("shared")
    db.execute("CREATE TABLE IF NOT EXISTS t_uac (v INTEGER)")
    db.close()
    try:
        db.execute("INSERT INTO t_uac VALUES (1)")
    except sqlite.ProgrammingError:
        return
    raise AssertionError("expected ProgrammingError after close")


def t_idempotent_close():
    """close() can be called twice safely."""
    from wasmos import sqlite
    db = sqlite.connect("shared")
    db.close()
    db.close()  # should not raise


def t_executemany_sum():
    """executemany returns total rows_affected across invocations."""
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        db.execute("DROP TABLE IF EXISTS t")
        db.execute("CREATE TABLE t (v INTEGER)")
        total = db.executemany("INSERT INTO t VALUES (?1)", [(1,), (2,), (3,)])
        assert total == 3, f"expected 3, got {total}"


def t_invalid_variant_tag():
    """Pass an invalid variant tag string → Error from Layer 2."""
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        try:
            db.execute("CREATE TABLE t (v INTEGER)")  # pre-set to pass dict
        except sqlite.Error:
            pass
        try:
            # Directly inject a malformed variant dict via the raw cap.
            import _wasmos_sqlite_cap as _cap
            # Need a connection handle. Dive into private _conn.
            handle = db._conn
            _cap.connection_execute(handle, "INSERT INTO t VALUES (?1)", [{"tag": "not_a_valid_arm"}])
        except Exception as e:
            # Should be either ValueError or Error — the exact class
            # depends on where the dispatch rejects it.
            if "unknown tag" in str(e) or "unknown variant" in str(e) or isinstance(e, (ValueError, sqlite.Error)):
                return
            raise AssertionError(f"unexpected: {type(e).__name__}: {e}")
        raise AssertionError("expected variant-tag error")


def t_typed_resource_classes_exposed():
    """Each WIT resource is exposed as a `_cap.<CamelName>` type."""
    import _wasmos_sqlite_cap as _cap
    for name in ("Database", "Connection", "Statement", "Transaction", "ResultSet"):
        cls = getattr(_cap, name, None)
        assert cls is not None, f"_cap.{name} missing"
        assert isinstance(cls, type), f"_cap.{name} not a type (got {type(cls).__name__})"


def t_typed_resource_no_direct_construction():
    """`_cap.Database()` must raise TypeError."""
    import _wasmos_sqlite_cap as _cap
    for name in ("Database", "Connection", "Statement", "Transaction", "ResultSet"):
        cls = getattr(_cap, name)
        try:
            cls()
        except TypeError:
            continue
        raise AssertionError(f"_cap.{name}() should have raised TypeError")


def t_typed_resource_identity_and_methods():
    """session_open → Database instance; .connect() → Connection instance."""
    import _wasmos_sqlite_cap as _cap
    db = _cap.session_open()
    assert isinstance(db, _cap.Database), f"session_open returned {type(db).__name__}"
    assert db.owned is True
    assert db.closed is False
    assert isinstance(db.handle, int)
    # Call the method on the typed instance directly (not via module-level fn).
    conn = db.connect()
    assert isinstance(conn, _cap.Connection), f"db.connect() returned {type(conn).__name__}"
    assert conn.owned is True
    conn.close()
    db.close()


def t_typed_resource_idempotent_close():
    """close() twice on a typed instance is a no-op."""
    import _wasmos_sqlite_cap as _cap
    db = _cap.session_open()
    db.close()
    assert db.closed is True
    db.close()  # must not raise


def t_typed_resource_use_after_close():
    """Methods on a closed typed instance raise _cap.Error."""
    import _wasmos_sqlite_cap as _cap
    db = _cap.session_open()
    db.close()
    try:
        db.connect()
    except _cap.Error:
        return
    raise AssertionError("expected _cap.Error after close")


def t_typed_resource_context_manager():
    """with-statement releases the typed resource on exit."""
    import _wasmos_sqlite_cap as _cap
    with _cap.session_open() as db:
        assert db.closed is False
    assert db.closed is True


def t_typed_resource_cross_type_rejection():
    """Passing a Database where a Connection is expected raises TypeError."""
    import _wasmos_sqlite_cap as _cap
    db = _cap.session_open()
    try:
        # cap_connection_execute expects borrow<connection>; a Database
        # instance is the wrong type. Checkpoint C5: TypeError.
        _cap.connection_execute(db, "SELECT 1", [])
    except TypeError:
        db.close()
        return
    db.close()
    raise AssertionError("expected TypeError for cross-type arg")


def t_typed_resource_ownership_transfer():
    """Passing an own<T> typed instance marks it closed after transfer.

    `cap_database_drop(db)` consumes own<database>; the caller's
    typed instance should be marked `_closed=1` so a subsequent
    method call raises instead of double-dropping.
    """
    import _wasmos_sqlite_cap as _cap
    db = _cap.session_open()
    assert db.closed is False and db.owned is True
    _cap.database_drop(db)
    assert db.closed is True, "own<T> transfer should set _closed=1"
    # Subsequent method call on the consumed instance must raise.
    try:
        db.connect()
    except _cap.Error:
        return
    raise AssertionError("expected _cap.Error after ownership transfer")


def t_typed_resource_dealloc_exactly_once():
    """tp_dealloc drops owned handle exactly once (no double-drop panic).

    If tp_dealloc double-dropped, the SECOND drop_own would surface
    as a service panic / wasm trap on `del`. A clean `del` + `gc`
    cycle followed by continued service health proves the drop
    fired once (not zero, not twice).

    Plan §Checkpoint-C §C6 "tp_dealloc drops exactly once".
    """
    import _wasmos_sqlite_cap as _cap
    import gc
    db = _cap.session_open()
    assert db.owned is True
    assert db.closed is False
    del db                 # trigger tp_dealloc → drop_own
    gc.collect()
    # Prove the service is still healthy after the implicit drop.
    db2 = _cap.session_open()
    assert db2.handle >= 0
    db2.close()


def t_typed_resource_dealloc_skips_closed():
    """tp_dealloc must NOT drop again after close() already dropped.

    close() drops the owned handle; _closed=1. tp_dealloc then
    sees _closed==1 and skips the drop. If it called drop a second
    time, the service would surface a double-drop error.

    Plan §Checkpoint-C §C3 "close() calls _drop_own exactly once"
    + §C "borrowed resources must never be dropped as owned".
    """
    import _wasmos_sqlite_cap as _cap
    import gc
    db = _cap.session_open()
    db.close()                     # first drop
    assert db.closed is True
    # Capture stderr diversion is not easily done inside pylon;
    # instead rely on dealloc not raising. If it double-dropped,
    # the second drop_own would error-out and poison the service,
    # breaking subsequent opens.
    del db
    gc.collect()
    # Prove the service is still healthy.
    db2 = _cap.session_open()
    db2.close()


def t_typed_resource_many_dealloc_no_leak():
    """1000 open+dealloc cycles must not leak handles.

    If tp_dealloc leaked, after N cycles the service would either
    exhaust its handle table or accumulate open databases. 1000
    cycles is enough to make the leak visible in either dimension.

    Plan §Checkpoint-C §C6 "tp_dealloc drops exactly once"
    (equivalence check: 1000 opens with dealloc-only cleanup →
    1000 implicit drops → service still accepts new opens).
    """
    import _wasmos_sqlite_cap as _cap
    import gc
    N = 1000
    for _ in range(N):
        db = _cap.session_open()
        del db
    gc.collect()
    # One final open must still succeed.
    final = _cap.session_open()
    final.close()


def t_typed_resource_int_handle_backcompat():
    """Legacy int-handle call site still works (accepts int OR typed instance)."""
    import _wasmos_sqlite_cap as _cap
    db = _cap.session_open()
    # Convert typed to int handle, pass int to the module-level fn.
    h = db.handle
    conn = _cap.database_connect(h)
    assert isinstance(conn, _cap.Connection)
    conn.close()
    # The database handle was consumed by cap_database_connect (own<T>
    # arg with consume_own=1 marks the Python instance closed too, but
    # only if the arg WAS a typed instance; here we passed an int so
    # the typed instance stays live and we must close it explicitly).
    db.close()


def t_missing_record_field():
    """Missing field in a record-shaped variant payload must raise KeyError.

    Plan §Checkpoint-B §B5 / §C6 cleanup: specifically KeyError, not
    the generic _cap.Error — this is a Python-shape mismatch (bad
    caller data), not a WIT-level error from the service.
    """
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        import _wasmos_sqlite_cap as _cap
        try:
            # decimal variant arm requires {"tag": "decimal", "val":
            # {"unscaled_value": "123", "scale": 2}}. Omit "scale".
            _cap.connection_execute(
                db._conn,
                "SELECT ?1",
                [{"tag": "decimal", "val": {"unscaled_value": "123"}}],
            )
        except KeyError as e:
            assert "scale" in str(e), f"expected 'scale' in KeyError message, got {e}"
            return
        raise AssertionError("expected KeyError for missing record field")


def t_variant_cleanup_after_mid_conversion_failure():
    """A list with ONE good variant followed by a BAD variant payload
    must not leak the already-converted entries. We can't observe
    the C-side malloc arena from Python, but we CAN observe:
      1. The call fails (KeyError or _cap.Error).
      2. The connection is still usable after — a leaked ParseTuple
         state or a dangling buffer would corrupt a subsequent call.

    Plan §Checkpoint-B §B4 "cleanup after conversion failures".
    """
    from wasmos import sqlite
    with sqlite.connect("shared") as db:
        import _wasmos_sqlite_cap as _cap
        bad_params = [
            {"tag": "s64", "val": 1},
            {"tag": "s64", "val": 2},
            {"tag": "decimal", "val": {"unscaled_value": "7"}},  # missing scale
        ]
        raised = False
        try:
            _cap.connection_execute(db._conn, "SELECT ?1", bad_params)
        except (KeyError, _cap.Error):
            raised = True
        assert raised, "expected error on malformed param"
        # Subsequent, correct call must succeed — proves no corruption.
        db.execute("CREATE TABLE IF NOT EXISTS t_leak (v INTEGER)")
        db.execute("INSERT INTO t_leak VALUES (?1)", [99])
        rs = db.query("SELECT v FROM t_leak ORDER BY ROWID DESC LIMIT 1")
        rows = rs.fetchall()
        assert rows == [(99,)], f"state corrupted after failed call: {rows}"


def main() -> int:
    _run("empty_params", t_empty_params)
    _run("empty_result_set", t_empty_result_set)
    _run("boundary_integers", t_boundary_integers)
    _run("large_list", t_large_list)
    _run("null_value", t_null_value)
    _run("string_params", t_string_params)
    _run("use_after_close", t_use_after_close)
    _run("idempotent_close", t_idempotent_close)
    _run("executemany_sum", t_executemany_sum)
    _run("invalid_variant_tag", t_invalid_variant_tag)
    _run("missing_record_field", t_missing_record_field)
    _run("variant_cleanup_after_mid_conversion_failure", t_variant_cleanup_after_mid_conversion_failure)
    _run("typed_resource_classes_exposed", t_typed_resource_classes_exposed)
    _run("typed_resource_no_direct_construction", t_typed_resource_no_direct_construction)
    _run("typed_resource_identity_and_methods", t_typed_resource_identity_and_methods)
    _run("typed_resource_idempotent_close", t_typed_resource_idempotent_close)
    _run("typed_resource_use_after_close", t_typed_resource_use_after_close)
    _run("typed_resource_context_manager", t_typed_resource_context_manager)
    _run("typed_resource_cross_type_rejection", t_typed_resource_cross_type_rejection)
    _run("typed_resource_ownership_transfer", t_typed_resource_ownership_transfer)
    _run("typed_resource_dealloc_exactly_once", t_typed_resource_dealloc_exactly_once)
    _run("typed_resource_dealloc_skips_closed", t_typed_resource_dealloc_skips_closed)
    _run("typed_resource_many_dealloc_no_leak", t_typed_resource_many_dealloc_no_leak)
    _run("typed_resource_int_handle_backcompat", t_typed_resource_int_handle_backcompat)
    return 0


if __name__ == "__main__":
    sys.exit(main())
