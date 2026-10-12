"""Phase 4 Python acceptance — run inside Sapera's rebuilt pylon.wasm.

Loaded by the Rust harness in `tests/python_acceptance_e2e.rs`. The
harness binds the native WasmOS SqliteService on the component's
ExecutionContext, then calls the component's entry point. This
script runs through `wasmos.sqlite` end-to-end and prints exactly one
JSON line to stdout:

    {"ok": true, "gates": {"g1": true, "g2": true, ...}}

A non-zero exit, a missing JSON line, or any ``gate`` set to false
is a failure.

Gates (restatement of Phase 4 acceptance in the REAL CPython path,
not just the Rust host harness):

  g1  `from wasmos import sqlite` import succeeds.
  g2  connect → execute(CREATE TABLE) → executemany(INSERT …) →
      query("SELECT value FROM numbers ORDER BY value") returns
      [(10,), (20,), (30,)].
  g3  Context manager closes resources (follow-up query raises
      ProgrammingError, confirming the connection is released).
  g4  AuthorizationError surfaces when the host policy denies a
      mutating statement (requires the harness to install
      ReadOnlySqlPolicy — the harness runs this script twice: once
      without the policy for g1-g3, once with for g4).

The script is self-describing: it reads the environment variable
``WASMOS_SQLITE_PY_TEST_PHASE`` which the harness sets to
``"functional"`` (gates 1-3) or ``"authorization"`` (gate 4).
"""

from __future__ import annotations

import json
import os
import sys
import traceback


def _emit(result: dict) -> None:
    """One JSON line to stdout; harness greps for ``"ok":``."""
    sys.stdout.write(json.dumps(result, default=str) + "\n")
    sys.stdout.flush()


def gates_functional() -> dict:
    gates: dict = {}
    try:
        from wasmos import sqlite  # g1

        gates["g1_import"] = True

        with sqlite.connect("shared") as db:
            # SELECT the ambient state is unknown — the harness may
            # or may not have left rows. For determinism, drop then
            # recreate the table.
            try:
                db.execute("DROP TABLE IF EXISTS numbers")
            except sqlite.Error:
                pass
            db.execute("CREATE TABLE numbers (value INTEGER)")
            db.executemany(
                "INSERT INTO numbers (value) VALUES (?1)",
                [(10,), (20,), (30,)],
            )
            rs = db.query("SELECT value FROM numbers ORDER BY value")
            rows = rs.fetchall()
            gates["g2_rows"] = rows == [(10,), (20,), (30,)]
            gates["g2_rows_actual"] = rows

        # g3: resources released by the context manager — a follow-
        # up operation on `db` should raise ProgrammingError.
        try:
            db.execute("SELECT 1")
            gates["g3_closed"] = False
            gates["g3_detail"] = "post-close execute did not raise"
        except sqlite.ProgrammingError:
            gates["g3_closed"] = True

        return {"ok": all(v is True for k, v in gates.items() if k.endswith(("_import", "_rows", "_closed"))),
                "gates": gates}
    except Exception as e:
        gates["error"] = f"{type(e).__name__}: {e}"
        gates["trace"] = traceback.format_exc()
        return {"ok": False, "gates": gates}


def gates_authorization() -> dict:
    gates: dict = {}
    try:
        from wasmos import sqlite

        try:
            with sqlite.connect("shared") as db:
                db.execute("CREATE TABLE IF NOT EXISTS forbidden (n INTEGER)")
            gates["g4_denied"] = False
            gates["g4_detail"] = "CREATE TABLE should have been denied under ReadOnlySqlPolicy"
        except sqlite.AuthorizationError as e:
            gates["g4_denied"] = True
            gates["g4_detail"] = f"{type(e).__name__}: {e}"
        except sqlite.Error as e:
            # Depending on how the policy surfaces, it may come
            # through as a different error class — still a denial.
            msg = str(e)
            if "ReadOnlySqlPolicy" in msg or "authorization" in msg.lower():
                gates["g4_denied"] = True
                gates["g4_detail"] = f"{type(e).__name__}: {msg}"
            else:
                gates["g4_denied"] = False
                gates["g4_detail"] = f"unexpected error: {type(e).__name__}: {msg}"

        return {"ok": gates.get("g4_denied") is True, "gates": gates}
    except Exception as e:
        gates["error"] = f"{type(e).__name__}: {e}"
        gates["trace"] = traceback.format_exc()
        return {"ok": False, "gates": gates}


def main() -> int:
    phase = os.environ.get("WASMOS_SQLITE_PY_TEST_PHASE", "functional").lower()
    if phase == "functional":
        result = gates_functional()
    elif phase == "authorization":
        result = gates_authorization()
    else:
        result = {"ok": False, "gates": {"error": f"unknown phase {phase!r}"}}
    _emit(result)
    return 0 if result.get("ok") else 1


if __name__ == "__main__":
    sys.exit(main())
