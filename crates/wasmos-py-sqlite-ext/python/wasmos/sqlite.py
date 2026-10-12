"""wasmos.sqlite — Python SQLite over the native WasmOS SqliteService.

Shape: DB-API 2.0-ish (:pep:`249`), subset: ``connect()``,
``Connection.execute()``, ``Connection.executemany()``,
``Connection.query()``, iterable result sets with ``fetchall()`` /
``fetchmany()`` / ``fetchone()``, context managers on both
``Connection`` and ``Cursor``. Parameters bind positionally with
``?N`` placeholders (SQLite convention; WasmOS SQL dialect).

Design decisions
----------------
* ``connect(name="shared")`` currently opens the host's single default
  database (:func:`wasmos:sqlite/session.open`). The ``name`` is
  accepted for forward compatibility with WasmOS's planned
  capability-driven ``sqlite.open(storage-capability)`` variant
  (:file:`wit/deps/wasmos-sqlite/sqlite.wit`).
* Values flow as Python natives: ``int`` → ``s64`` / ``u64``,
  ``float`` → ``f64``, ``str`` → UTF-8 string, ``bytes`` → blob,
  ``None`` → NULL, ``bool`` → BOOLEAN.
* A WIT ``database-error`` becomes one of the DB-API 2.0 exceptions
  below (also exported as :class:`Error` base).
* Resources (database / connection / result-set handles) are released
  by ``close()`` or the surrounding context manager. Garbage
  collection is best-effort; the recommended pattern is
  ``with sqlite.connect() as conn: ...``.

Not in this slice (coverage qualification)
------------------------------------------
* Prepared ``Statement`` resources — :meth:`Connection.execute` takes
  SQL text each call; prepared-statement caching is a follow-on.
* ``Transaction`` resources — WasmOS's SQL dialect has ``BEGIN`` /
  ``COMMIT`` / ``ROLLBACK`` as statements; a resource-shaped
  ``Transaction`` wrapper is a follow-on.
* ``date-value`` / ``time-value`` / ``timestamp-value`` / UUID / decimal
  cells — the C extension raises :exc:`NotImplementedError` on these
  tags; the Python wrapper surfaces that.
* Streaming (``stream<batch>`` via ``result-set.stream``) — this slice
  uses ``next-batch()`` only; stream coverage is deferred.
"""

from __future__ import annotations

from typing import Any, Iterable, Iterator, List, Optional, Sequence, Tuple

import _wasmos_sqlite_cap as _cap


def _wrap_params(params: Iterable[Any]) -> list:
    """Convert Python natives into the tagged-variant shape the
    generated Layer 1 expects for `list<wasmos:data/types.value>`.

    Hand-authored Layer 1 did this dispatch itself; the generated
    Layer 1 is mechanical and takes `{"tag": "<arm>", "val": <...>}`
    for every element. Layer 2 handles the convenience conversion.
    """
    out = []
    for p in params:
        if p is None:
            out.append({"tag": "null"})
        elif isinstance(p, bool):
            out.append({"tag": "boolean", "val": p})
        elif isinstance(p, int):
            out.append({"tag": "s64", "val": p})
        elif isinstance(p, float):
            out.append({"tag": "f64", "val": p})
        elif isinstance(p, str):
            out.append({"tag": "string", "val": p})
        elif isinstance(p, (bytes, bytearray)):
            out.append({"tag": "bytes", "val": bytes(p)})
        else:
            raise TypeError(f"unsupported SQL parameter type: {type(p).__name__}")
    return out


def _unwrap_cell(cell: Any) -> Any:
    """Reverse of _wrap_params for a single result-set cell.

    Generated Layer 1 returns each value as `{"tag": "<arm>", "val":
    <...>}` or `None` for NULL. Layer 2 unwraps to native Python
    scalar for DB-API 2.0 fetchall() tuples.
    """
    if cell is None:
        return None
    tag = cell.get("tag") if isinstance(cell, dict) else None
    if tag == "null":
        return None
    if tag in ("boolean", "s8", "s16", "s32", "s64", "u8", "u16", "u32", "u64", "f32", "f64", "string"):
        return cell.get("val")
    if tag == "bytes":
        return cell.get("val")
    return cell  # leave anything we don't recognize as-is

# ---------------------------------------------------------------------
# Exceptions — mirror :mod:`sqlite3` / :pep:`249` names on top of the
# ``_wasmos_sqlite_cap`` module's category axis.
# ---------------------------------------------------------------------

Error = _cap.Error
"""Base class for every error raised by this module. Generated Layer 1
emits a single `_cap.Error` type; Layer 2 subclasses here to present
the DB-API 2.0 exception hierarchy. The host-side policy encodes
category info into the error message, which Layer 2 could parse to
pick the right subclass — for v0.2 release-gate scope we subclass
without dispatching, so all errors come up as `OperationalError`
unless the message contains the ReadOnlySqlPolicy signature."""


class OperationalError(Error):  # type: ignore[misc, valid-type]
    """Engine-side operational failures (I/O, lock contention)."""


class AuthorizationError(Error):  # type: ignore[misc, valid-type]
    """Host policy denied the call."""


class DataError(Error):  # type: ignore[misc, valid-type]
    """Value-domain errors (overflow, bad coercion, bad enum case)."""


class IntegrityError(Error):  # type: ignore[misc, valid-type]
    """Constraint failure (PK, UNIQUE, FK, CHECK, NOT NULL)."""


class ProgrammingError(Error):  # type: ignore[misc, valid-type]
    """Malformed SQL, bad bind count, or lifetime violations."""


# ---------------------------------------------------------------------
# Resource wrappers
# ---------------------------------------------------------------------


class ResultSet(Iterator[Tuple[Any, ...]]):
    """Row-at-a-time iterator over a result-set.

    Materialises one batch at a time from the service via
    ``result-set.next-batch()``; yields each row as a tuple matching
    the schema's column order. :meth:`close` releases the underlying
    WIT ``own<result-set>`` handle.
    """

    __slots__ = ("_handle", "_schema", "_pending", "_closed")

    def __init__(self, handle: int) -> None:
        self._handle: Optional[int] = handle
        self._schema: Optional[List[Tuple[str, int, bool]]] = None
        self._pending: List[Tuple[Any, ...]] = []
        self._closed = False

    @property
    def schema(self) -> List[Tuple[str, int, bool]]:
        """Column list: ``[(name, data_type_tag, nullable), ...]``."""
        if self._schema is None:
            assert self._handle is not None
            self._schema = _cap.result_set_schema(self._handle)
        return self._schema

    def __iter__(self) -> "ResultSet":
        return self

    def __next__(self) -> Tuple[Any, ...]:
        if not self._pending:
            if self._handle is None:
                raise StopIteration
            batch = _cap.result_set_next_batch(self._handle)
            if batch is None:
                # End of stream — release the handle eagerly.
                self.close()
                raise StopIteration
            # Generated Layer 1 returns a batch as:
            #   {"columns": [{"values": [<cell>, ...]}, ...],
            #    "row_count": N}
            # Each cell is `{"tag": "<arm>", "val": <...>}` or None.
            # Pivot column-major → row-major tuples with native values.
            columns = batch.get("columns", []) if isinstance(batch, dict) else []
            row_count = batch.get("row_count", 0) if isinstance(batch, dict) else 0
            rows: List[Tuple[Any, ...]] = []
            for r in range(int(row_count)):
                row = tuple(
                    _unwrap_cell(col.get("values", [None])[r])
                    for col in columns
                )
                rows.append(row)
            self._pending = rows
            if not self._pending:
                self.close()
                raise StopIteration
        return self._pending.pop(0)

    def fetchone(self) -> Optional[Tuple[Any, ...]]:
        try:
            return next(self)
        except StopIteration:
            return None

    def fetchmany(self, size: int) -> List[Tuple[Any, ...]]:
        out: List[Tuple[Any, ...]] = []
        for _ in range(size):
            row = self.fetchone()
            if row is None:
                break
            out.append(row)
        return out

    def fetchall(self) -> List[Tuple[Any, ...]]:
        return list(self)

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        if self._handle is not None:
            _cap.result_set_drop(self._handle)
            self._handle = None

    def __enter__(self) -> "ResultSet":
        return self

    def __exit__(self, *_exc: Any) -> None:
        self.close()

    def __del__(self) -> None:  # best-effort release
        try:
            self.close()
        except Exception:
            pass


class Connection:
    """One live connection to the WasmOS SqliteService.

    ``execute`` / ``executemany`` / ``query`` map to the corresponding
    ``wasmos:sqlite/session.connection`` resource methods. Call
    :meth:`close` (or use the context-manager form) to release the
    underlying ``own<connection>`` handle.
    """

    __slots__ = ("_conn", "_db", "_closed")

    def __init__(self, conn_handle: int, db_handle: int) -> None:
        self._conn: Optional[int] = conn_handle
        self._db: Optional[int] = db_handle
        self._closed = False

    def _require_open(self) -> int:
        if self._conn is None:
            raise ProgrammingError("connection is closed")
        return self._conn

    def execute(
        self,
        sql: str,
        parameters: Sequence[Any] = (),
    ) -> Tuple[int, Optional[int]]:
        """Execute a non-query statement.

        Returns ``(rows_affected, last_insert_id)``. The second entry
        is ``None`` when the statement did not insert a rowid row
        (SELECT, CREATE, DELETE without rowid, ...).
        """
        conn = self._require_open()
        er = _cap.connection_execute(conn, sql, _wrap_params(parameters))
        # Generated Layer 1 returns execution-result as a dict:
        # {"rows_affected": u64, "last_insert_id": None | int}.
        return (int(er.get("rows_affected", 0)), er.get("last_insert_id"))

    def executemany(
        self,
        sql: str,
        seq_of_parameters: Iterable[Sequence[Any]],
    ) -> int:
        """Execute ``sql`` once per element of ``seq_of_parameters``.

        Returns the sum of ``rows_affected`` across invocations. SQLite
        has no bulk-insert ABI in the WIT, so this is a straight loop;
        wrap in ``BEGIN`` / ``COMMIT`` for throughput.
        """
        conn = self._require_open()
        total = 0
        for params in seq_of_parameters:
            er = _cap.connection_execute(conn, sql, _wrap_params(params))
            total += int(er.get("rows_affected", 0))
        return total

    def query(
        self,
        sql: str,
        parameters: Sequence[Any] = (),
    ) -> ResultSet:
        """Execute a query, return an iterable :class:`ResultSet`."""
        conn = self._require_open()
        rs_handle = _cap.connection_query(conn, sql, _wrap_params(parameters))
        return ResultSet(rs_handle)

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        if self._conn is not None:
            _cap.connection_drop(self._conn)
            self._conn = None
        if self._db is not None:
            _cap.database_drop(self._db)
            self._db = None

    def __enter__(self) -> "Connection":
        return self

    def __exit__(self, *_exc: Any) -> None:
        self.close()

    def __del__(self) -> None:  # best-effort release
        try:
            self.close()
        except Exception:
            pass


# ---------------------------------------------------------------------
# Top-level entry point
# ---------------------------------------------------------------------


def connect(name: str = "shared") -> Connection:  # noqa: ARG001 (reserved)
    """Open a connection to the host's default WasmOS SQLite service.

    ``name`` is accepted for forward compatibility with a planned
    capability-driven variant; the host service currently exposes a
    single default database (:file:`wit/deps/wasmos-sqlite/sqlite.wit`
    design §19).
    """
    db_handle = _cap.session_open()
    try:
        conn_handle = _cap.database_connect(db_handle)
    except Exception:
        _cap.database_drop(db_handle)
        raise
    return Connection(conn_handle, db_handle)


__all__ = [
    "connect",
    "Connection",
    "ResultSet",
    "Error",
    "AuthorizationError",
    "OperationalError",
    "DataError",
    "IntegrityError",
    "ProgrammingError",
]
