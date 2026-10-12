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

# ---------------------------------------------------------------------
# Exceptions — mirror :mod:`sqlite3` / :pep:`249` names on top of the
# ``_wasmos_sqlite_cap`` module's category axis.
# ---------------------------------------------------------------------

Error = _cap.Error
"""Base class for every error raised by this module."""

AuthorizationError = _cap.AuthorizationError
"""Raised when the WasmOS :class:`CapabilityPolicy` denied the call."""

OperationalError = _cap.OperationalError
"""Raised for engine-side operational failures (I/O, lock contention)."""

DataError = _cap.DataError
"""Raised for value-domain errors (overflow, bad coercion, bad enum case)."""

IntegrityError = _cap.IntegrityError
"""Raised when a constraint fails (PK, UNIQUE, FK, CHECK, NOT NULL)."""

ProgrammingError = _cap.ProgrammingError
"""Raised for malformed SQL, bad bind count, or lifetime violations."""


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
            self._schema = _cap.rs_schema(self._handle)
        return self._schema

    def __iter__(self) -> "ResultSet":
        return self

    def __next__(self) -> Tuple[Any, ...]:
        if not self._pending:
            if self._handle is None:
                raise StopIteration
            batch = _cap.rs_next_batch(self._handle)
            if batch is None:
                # End of stream — release the handle eagerly.
                self.close()
                raise StopIteration
            self._pending = batch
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
            _cap.rs_drop(self._handle)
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
        return _cap.conn_execute(conn, sql, list(parameters))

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
            rows, _last = _cap.conn_execute(conn, sql, list(params))
            total += rows
        return total

    def query(
        self,
        sql: str,
        parameters: Sequence[Any] = (),
    ) -> ResultSet:
        """Execute a query, return an iterable :class:`ResultSet`."""
        conn = self._require_open()
        rs_handle = _cap.conn_query(conn, sql, list(parameters))
        return ResultSet(rs_handle)

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        if self._conn is not None:
            _cap.conn_drop(self._conn)
            self._conn = None
        if self._db is not None:
            _cap.db_drop(self._db)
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
        conn_handle = _cap.db_connect(db_handle)
    except Exception:
        _cap.db_drop(db_handle)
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
