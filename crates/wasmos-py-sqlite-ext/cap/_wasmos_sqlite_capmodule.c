/* _wasmos_sqlite_cap — CPython C extension routing SQL calls
 * through the WasmOS native SqliteService (wasmos:sqlite/session@1.0.0
 * + wasmos:data/result-set@1.0.0).
 *
 * This cap is additive: it coexists with Sapera's existing
 * `_sqlite_capability` (which backs `import sqlite3`). The Python-
 * facing wrapper exposes `from wasmos import sqlite` — DB-API-2.0-
 * shaped — on top of the raw functions declared here.
 *
 * The C surface stays intentionally low-level: handles are exposed as
 * Python integers (the int32_t rep lifted out of each wit-bindgen-c
 * `own<T> { int32_t __handle; }` struct). Resource ownership /
 * lifetime is managed by the Python wrapper (via __enter__/__exit__
 * and explicit close()); this module provides the primitives.
 *
 * Low-level surface:
 *   _wasmos_sqlite_cap.session_open() -> int                        # own<database>
 *   _wasmos_sqlite_cap.db_connect(db) -> int                        # own<connection>
 *   _wasmos_sqlite_cap.db_drop(db)
 *   _wasmos_sqlite_cap.conn_execute(conn, sql, params) -> (rows, last_insert_id|None)
 *   _wasmos_sqlite_cap.conn_query(conn, sql, params) -> int         # own<result-set>
 *   _wasmos_sqlite_cap.conn_drop(conn)
 *   _wasmos_sqlite_cap.rs_schema(rs) -> list[(name, data_type, nullable)]
 *   _wasmos_sqlite_cap.rs_next_batch(rs) -> list[list[cell]] | None  # None = end
 *   _wasmos_sqlite_cap.rs_drop(rs)
 *
 * A WIT-level error becomes one of these Python exceptions:
 *   _wasmos_sqlite_cap.Error            (base)
 *   _wasmos_sqlite_cap.AuthorizationError
 *   _wasmos_sqlite_cap.OperationalError
 *   _wasmos_sqlite_cap.DataError
 *   _wasmos_sqlite_cap.IntegrityError
 *   _wasmos_sqlite_cap.ProgrammingError
 * The wrapper layer maps these to DB-API 2.0 names.
 */

#define PY_SSIZE_T_CLEAN
#include <Python.h>
#include <string.h>
#include <stdint.h>
#include "gen/wasmos_sqlite_cap_import.h"

/* ------------------------------------------------------------------ */
/* Exception types — the Python wrapper translates these to DB-API    */
/* 2.0 shapes. We expose the full error-category axis so a Python     */
/* caller that wants to pattern-match on cause can.                   */
/* ------------------------------------------------------------------ */

static PyObject *WasmosSqliteError            = NULL;
static PyObject *WasmosSqliteAuthorizationErr = NULL;
static PyObject *WasmosSqliteOperationalErr   = NULL;
static PyObject *WasmosSqliteDataErr          = NULL;
static PyObject *WasmosSqliteIntegrityErr     = NULL;
static PyObject *WasmosSqliteProgrammingErr   = NULL;

/* The WIT `error-category` enum ordering lives in wasmos:data/types.
 * We mirror it here as named constants; the exact numeric values are
 * stable (see wasmos-data design §16). */
#define EC_OPERATIONAL   0
#define EC_DATA          1
#define EC_INTEGRITY     2
#define EC_PROGRAMMING   3
#define EC_AUTHORIZATION 4

/* Raise a Python exception from a WIT `database-error`. Takes
 * ownership of the error's heap allocations (frees via the
 * wit-bindgen-c `_free` helper after extracting fields). */
static void raise_from_dberror(wasmos_sqlite_session_database_error_t *err)
{
    const char *msg = (err->message.len > 0 && err->message.ptr)
        ? (const char *) err->message.ptr : "(no message)";
    PyObject *exc_type;

    switch (err->category) {
        case EC_AUTHORIZATION: exc_type = WasmosSqliteAuthorizationErr; break;
        case EC_DATA:          exc_type = WasmosSqliteDataErr;          break;
        case EC_INTEGRITY:     exc_type = WasmosSqliteIntegrityErr;     break;
        case EC_PROGRAMMING:   exc_type = WasmosSqliteProgrammingErr;   break;
        case EC_OPERATIONAL:
        default:               exc_type = WasmosSqliteOperationalErr;   break;
    }
    PyErr_Format(exc_type, "%.*s",
                 (int) err->message.len, msg);
    wasmos_sqlite_session_database_error_free(err);
}

/* ------------------------------------------------------------------ */
/* PyObject → wasmos_data_types_value_t                               */
/* ------------------------------------------------------------------ */

static int py_to_wit_value(PyObject *src, wasmos_data_types_value_t *out)
{
    memset(out, 0, sizeof(*out));

    if (src == Py_None) {
        out->tag = WASMOS_DATA_TYPES_VALUE_NULL;
        return 0;
    }
    if (PyBool_Check(src)) {
        out->tag = WASMOS_DATA_TYPES_VALUE_BOOLEAN;
        out->val.boolean = (src == Py_True);
        return 0;
    }
    if (PyLong_Check(src)) {
        /* Try s64 first; fall back to u64 for very large positives. */
        int overflow = 0;
        long long v = PyLong_AsLongLongAndOverflow(src, &overflow);
        if (overflow == 0 && !PyErr_Occurred()) {
            out->tag = WASMOS_DATA_TYPES_VALUE_S64;
            out->val.s64 = (int64_t) v;
            return 0;
        }
        PyErr_Clear();
        unsigned long long u = PyLong_AsUnsignedLongLong(src);
        if (!PyErr_Occurred()) {
            out->tag = WASMOS_DATA_TYPES_VALUE_U64;
            out->val.u64 = (uint64_t) u;
            return 0;
        }
        PyErr_SetString(PyExc_OverflowError,
                        "integer parameter too large for SQL");
        return -1;
    }
    if (PyFloat_Check(src)) {
        out->tag = WASMOS_DATA_TYPES_VALUE_F64;
        out->val.f64 = PyFloat_AsDouble(src);
        return 0;
    }
    if (PyUnicode_Check(src)) {
        Py_ssize_t sz;
        const char *s = PyUnicode_AsUTF8AndSize(src, &sz);
        if (!s) return -1;
        /* wit-bindgen-c `list_u8_t` for strings is heap-allocated.
         * The guest side owns the memory until the host call takes it;
         * wit-bindgen-c will free after lowering. */
        uint8_t *buf = (uint8_t *) PyMem_Malloc((size_t) sz);
        if (!buf && sz > 0) { PyErr_NoMemory(); return -1; }
        if (sz > 0) memcpy(buf, s, (size_t) sz);
        out->tag = WASMOS_DATA_TYPES_VALUE_STRING;
        out->val.string.ptr = buf;
        out->val.string.len = (size_t) sz;
        return 0;
    }
    if (PyBytes_Check(src)) {
        char *s;
        Py_ssize_t sz;
        if (PyBytes_AsStringAndSize(src, &s, &sz) < 0) return -1;
        uint8_t *buf = (uint8_t *) PyMem_Malloc((size_t) sz);
        if (!buf && sz > 0) { PyErr_NoMemory(); return -1; }
        if (sz > 0) memcpy(buf, s, (size_t) sz);
        out->tag = WASMOS_DATA_TYPES_VALUE_BYTES;
        out->val.bytes.ptr = buf;
        out->val.bytes.len = (size_t) sz;
        return 0;
    }
    PyErr_Format(PyExc_TypeError,
                 "unsupported parameter type: %s",
                 Py_TYPE(src)->tp_name);
    return -1;
}

/* wasmos_data_types_value_t → PyObject (new reference) */
static PyObject *wit_value_to_py(const wasmos_data_types_value_t *v)
{
    switch (v->tag) {
        case WASMOS_DATA_TYPES_VALUE_NULL:    Py_RETURN_NONE;
        case WASMOS_DATA_TYPES_VALUE_BOOLEAN: return PyBool_FromLong(v->val.boolean);
        case WASMOS_DATA_TYPES_VALUE_S8:      return PyLong_FromLong(v->val.s8);
        case WASMOS_DATA_TYPES_VALUE_S16:     return PyLong_FromLong(v->val.s16);
        case WASMOS_DATA_TYPES_VALUE_S32:     return PyLong_FromLong(v->val.s32);
        case WASMOS_DATA_TYPES_VALUE_S64:     return PyLong_FromLongLong(v->val.s64);
        case WASMOS_DATA_TYPES_VALUE_U8:      return PyLong_FromUnsignedLong(v->val.u8);
        case WASMOS_DATA_TYPES_VALUE_U16:     return PyLong_FromUnsignedLong(v->val.u16);
        case WASMOS_DATA_TYPES_VALUE_U32:     return PyLong_FromUnsignedLong(v->val.u32);
        case WASMOS_DATA_TYPES_VALUE_U64:     return PyLong_FromUnsignedLongLong(v->val.u64);
        case WASMOS_DATA_TYPES_VALUE_F32:     return PyFloat_FromDouble((double) v->val.f32);
        case WASMOS_DATA_TYPES_VALUE_F64:     return PyFloat_FromDouble(v->val.f64);
        case WASMOS_DATA_TYPES_VALUE_STRING:
            return PyUnicode_FromStringAndSize((const char *) v->val.string.ptr,
                                               (Py_ssize_t) v->val.string.len);
        case WASMOS_DATA_TYPES_VALUE_BYTES:
            return PyBytes_FromStringAndSize((const char *) v->val.bytes.ptr,
                                             (Py_ssize_t) v->val.bytes.len);
        default:
            /* Date / time / decimal / uuid: surface as the raw tag + bytes
             * for now. The Python wrapper can enrich this when a real
             * consumer demands it. */
            PyErr_Format(PyExc_NotImplementedError,
                         "wasmos.sqlite: value tag %u not yet supported",
                         (unsigned) v->tag);
            return NULL;
    }
}

/* ------------------------------------------------------------------ */
/* Params list → wit-bindgen-c `list_value_t` (heap-allocated)        */
/* ------------------------------------------------------------------ */

static int build_params(PyObject *params, wasmos_sqlite_session_list_value_t *out)
{
    if (params == NULL || params == Py_None) {
        out->ptr = NULL;
        out->len = 0;
        return 0;
    }
    PyObject *seq = PySequence_Fast(params, "parameters must be a sequence");
    if (!seq) return -1;
    Py_ssize_t n = PySequence_Fast_GET_SIZE(seq);
    wasmos_data_types_value_t *buf = NULL;
    if (n > 0) {
        buf = (wasmos_data_types_value_t *)
            PyMem_Malloc(sizeof(wasmos_data_types_value_t) * (size_t) n);
        if (!buf) { Py_DECREF(seq); PyErr_NoMemory(); return -1; }
    }
    for (Py_ssize_t i = 0; i < n; i++) {
        PyObject *item = PySequence_Fast_GET_ITEM(seq, i);
        if (py_to_wit_value(item, &buf[i]) < 0) {
            /* Free partially-converted values. */
            for (Py_ssize_t j = 0; j < i; j++) {
                wasmos_sqlite_session_value_free(&buf[j]);
            }
            PyMem_Free(buf);
            Py_DECREF(seq);
            return -1;
        }
    }
    out->ptr = buf;
    out->len = (size_t) n;
    Py_DECREF(seq);
    return 0;
}

/* ------------------------------------------------------------------ */
/* Method implementations                                             */
/* ------------------------------------------------------------------ */

static PyObject *
cap_session_open(PyObject *self, PyObject *Py_UNUSED(args))
{
    wasmos_sqlite_session_own_database_t ret;
    wasmos_sqlite_session_database_error_t err;
    if (!wasmos_sqlite_session_open(&ret, &err)) {
        raise_from_dberror(&err);
        return NULL;
    }
    return PyLong_FromLong(ret.__handle);
}

static PyObject *
cap_db_connect(PyObject *self, PyObject *args)
{
    long db_handle;
    if (!PyArg_ParseTuple(args, "l:db_connect", &db_handle)) return NULL;

    wasmos_sqlite_session_borrow_database_t db = { .__handle = (int32_t) db_handle };
    wasmos_sqlite_session_own_connection_t ret;
    wasmos_sqlite_session_database_error_t err;
    if (!wasmos_sqlite_session_method_database_connect(db, &ret, &err)) {
        raise_from_dberror(&err);
        return NULL;
    }
    return PyLong_FromLong(ret.__handle);
}

static PyObject *
cap_db_drop(PyObject *self, PyObject *args)
{
    long handle;
    if (!PyArg_ParseTuple(args, "l:db_drop", &handle)) return NULL;
    wasmos_sqlite_session_own_database_t own = { .__handle = (int32_t) handle };
    wasmos_sqlite_session_database_drop_own(own);
    Py_RETURN_NONE;
}

static PyObject *
cap_conn_execute(PyObject *self, PyObject *args)
{
    long conn_handle;
    const char *sql; Py_ssize_t sql_len;
    PyObject *params;
    if (!PyArg_ParseTuple(args, "ls#O:conn_execute",
                          &conn_handle, &sql, &sql_len, &params)) return NULL;

    wasmos_sqlite_session_borrow_connection_t conn = { .__handle = (int32_t) conn_handle };

    /* Copy sql into a heap-allocated list_u8_t (owned by WIT call). */
    wasmos_sqlite_cap_import_string_t sql_wit;
    sql_wit.len = (size_t) sql_len;
    sql_wit.ptr = (uint8_t *) PyMem_Malloc(sql_wit.len > 0 ? sql_wit.len : 1);
    if (!sql_wit.ptr) { PyErr_NoMemory(); return NULL; }
    if (sql_len > 0) memcpy(sql_wit.ptr, sql, (size_t) sql_len);

    wasmos_sqlite_session_list_value_t p;
    if (build_params(params, &p) < 0) {
        PyMem_Free(sql_wit.ptr);
        return NULL;
    }

    wasmos_sqlite_session_execution_result_t ret;
    wasmos_sqlite_session_database_error_t err;
    if (!wasmos_sqlite_session_method_connection_execute(conn, &sql_wit, &p, &ret, &err)) {
        raise_from_dberror(&err);
        return NULL;
    }
    PyObject *last_id = ret.last_insert_id.is_some
        ? PyLong_FromLongLong((long long) ret.last_insert_id.val)
        : (Py_INCREF(Py_None), Py_None);
    return Py_BuildValue("(KN)", (unsigned long long) ret.rows_affected, last_id);
}

static PyObject *
cap_conn_query(PyObject *self, PyObject *args)
{
    long conn_handle;
    const char *sql; Py_ssize_t sql_len;
    PyObject *params;
    if (!PyArg_ParseTuple(args, "ls#O:conn_query",
                          &conn_handle, &sql, &sql_len, &params)) return NULL;

    wasmos_sqlite_session_borrow_connection_t conn = { .__handle = (int32_t) conn_handle };

    wasmos_sqlite_cap_import_string_t sql_wit;
    sql_wit.len = (size_t) sql_len;
    sql_wit.ptr = (uint8_t *) PyMem_Malloc(sql_wit.len > 0 ? sql_wit.len : 1);
    if (!sql_wit.ptr) { PyErr_NoMemory(); return NULL; }
    if (sql_len > 0) memcpy(sql_wit.ptr, sql, (size_t) sql_len);

    wasmos_sqlite_session_list_value_t p;
    if (build_params(params, &p) < 0) { PyMem_Free(sql_wit.ptr); return NULL; }

    wasmos_sqlite_session_own_result_set_t ret;
    wasmos_sqlite_session_database_error_t err;
    if (!wasmos_sqlite_session_method_connection_query(conn, &sql_wit, &p, &ret, &err)) {
        raise_from_dberror(&err);
        return NULL;
    }
    return PyLong_FromLong(ret.__handle);
}

static PyObject *
cap_conn_drop(PyObject *self, PyObject *args)
{
    long handle;
    if (!PyArg_ParseTuple(args, "l:conn_drop", &handle)) return NULL;
    wasmos_sqlite_session_own_connection_t own = { .__handle = (int32_t) handle };
    wasmos_sqlite_session_connection_drop_own(own);
    Py_RETURN_NONE;
}

/* result-set helpers */

static PyObject *
cap_rs_schema(PyObject *self, PyObject *args)
{
    long rs_handle;
    if (!PyArg_ParseTuple(args, "l:rs_schema", &rs_handle)) return NULL;
    wasmos_data_result_set_borrow_result_set_t rs = { .__handle = (int32_t) rs_handle };
    wasmos_data_result_set_schema_t schema;
    wasmos_data_result_set_method_result_set_schema(rs, &schema);

    PyObject *list = PyList_New((Py_ssize_t) schema.columns.len);
    if (!list) { wasmos_data_result_set_schema_free(&schema); return NULL; }
    for (size_t i = 0; i < schema.columns.len; i++) {
        wasmos_data_types_column_t *col = &schema.columns.ptr[i];
        PyObject *tup = Py_BuildValue(
            "(s#iO)",
            (const char *) col->name.ptr, (Py_ssize_t) col->name.len,
            (int) col->data_type,
            col->nullable ? Py_True : Py_False);
        if (!tup) { Py_DECREF(list); wasmos_data_result_set_schema_free(&schema); return NULL; }
        PyList_SET_ITEM(list, (Py_ssize_t) i, tup);
    }
    wasmos_data_result_set_schema_free(&schema);
    return list;
}

static PyObject *
cap_rs_next_batch(PyObject *self, PyObject *args)
{
    long rs_handle;
    if (!PyArg_ParseTuple(args, "l:rs_next_batch", &rs_handle)) return NULL;
    wasmos_data_result_set_borrow_result_set_t rs = { .__handle = (int32_t) rs_handle };

    wasmos_data_result_set_option_batch_t opt_batch;
    wasmos_data_result_set_database_error_t err;
    if (!wasmos_data_result_set_method_result_set_next_batch(rs, &opt_batch, &err)) {
        raise_from_dberror(&err);
        return NULL;
    }
    if (!opt_batch.is_some) {
        /* End of stream. */
        wasmos_data_result_set_option_batch_free(&opt_batch);
        Py_RETURN_NONE;
    }

    /* Columnar → row-major: build a list of rows. */
    const wasmos_data_types_batch_t *batch = &opt_batch.val;
    Py_ssize_t ncols = (Py_ssize_t) batch->columns.len;
    Py_ssize_t nrows = (Py_ssize_t) batch->row_count;

    PyObject *rows = PyList_New(nrows);
    if (!rows) { wasmos_data_result_set_option_batch_free(&opt_batch); return NULL; }

    for (Py_ssize_t r = 0; r < nrows; r++) {
        PyObject *row = PyTuple_New(ncols);
        if (!row) {
            Py_DECREF(rows);
            wasmos_data_result_set_option_batch_free(&opt_batch);
            return NULL;
        }
        for (Py_ssize_t c = 0; c < ncols; c++) {
            wasmos_data_types_column_data_t *cd = &batch->columns.ptr[c];
            wasmos_data_types_option_value_t *cell = &cd->values.ptr[r];
            PyObject *py_cell;
            if (!cell->is_some) {
                Py_INCREF(Py_None);
                py_cell = Py_None;
            } else {
                py_cell = wit_value_to_py(&cell->val);
                if (!py_cell) {
                    Py_DECREF(row);
                    Py_DECREF(rows);
                    wasmos_data_result_set_option_batch_free(&opt_batch);
                    return NULL;
                }
            }
            PyTuple_SET_ITEM(row, c, py_cell);
        }
        PyList_SET_ITEM(rows, r, row);
    }
    wasmos_data_result_set_option_batch_free(&opt_batch);
    return rows;
}

static PyObject *
cap_rs_drop(PyObject *self, PyObject *args)
{
    long handle;
    if (!PyArg_ParseTuple(args, "l:rs_drop", &handle)) return NULL;
    wasmos_data_result_set_own_result_set_t own = { .__handle = (int32_t) handle };
    wasmos_data_result_set_result_set_drop_own(own);
    Py_RETURN_NONE;
}

/* ------------------------------------------------------------------ */
/* Module definition                                                  */
/* ------------------------------------------------------------------ */

static PyMethodDef CapMethods[] = {
    {"session_open",   cap_session_open,  METH_NOARGS,  "Open a database handle."},
    {"db_connect",     cap_db_connect,    METH_VARARGS, "Open a connection on a database."},
    {"db_drop",        cap_db_drop,       METH_VARARGS, "Drop a database own-handle."},
    {"conn_execute",   cap_conn_execute,  METH_VARARGS, "Execute a non-query statement."},
    {"conn_query",     cap_conn_query,    METH_VARARGS, "Execute a query, return result-set handle."},
    {"conn_drop",      cap_conn_drop,     METH_VARARGS, "Drop a connection own-handle."},
    {"rs_schema",      cap_rs_schema,     METH_VARARGS, "Return result-set schema."},
    {"rs_next_batch",  cap_rs_next_batch, METH_VARARGS, "Return next batch as list[tuple] or None."},
    {"rs_drop",        cap_rs_drop,       METH_VARARGS, "Drop a result-set own-handle."},
    {NULL, NULL, 0, NULL}
};

static struct PyModuleDef capmodule = {
    PyModuleDef_HEAD_INIT, "_wasmos_sqlite_cap", NULL, -1, CapMethods,
    NULL, NULL, NULL, NULL
};

PyMODINIT_FUNC
PyInit__wasmos_sqlite_cap(void)
{
    PyObject *m = PyModule_Create(&capmodule);
    if (!m) return NULL;

    WasmosSqliteError = PyErr_NewException("_wasmos_sqlite_cap.Error", NULL, NULL);
    WasmosSqliteAuthorizationErr = PyErr_NewException(
        "_wasmos_sqlite_cap.AuthorizationError", WasmosSqliteError, NULL);
    WasmosSqliteOperationalErr = PyErr_NewException(
        "_wasmos_sqlite_cap.OperationalError", WasmosSqliteError, NULL);
    WasmosSqliteDataErr = PyErr_NewException(
        "_wasmos_sqlite_cap.DataError", WasmosSqliteError, NULL);
    WasmosSqliteIntegrityErr = PyErr_NewException(
        "_wasmos_sqlite_cap.IntegrityError", WasmosSqliteError, NULL);
    WasmosSqliteProgrammingErr = PyErr_NewException(
        "_wasmos_sqlite_cap.ProgrammingError", WasmosSqliteError, NULL);

    if (!WasmosSqliteError || !WasmosSqliteAuthorizationErr
        || !WasmosSqliteOperationalErr || !WasmosSqliteDataErr
        || !WasmosSqliteIntegrityErr || !WasmosSqliteProgrammingErr) {
        return NULL;
    }
    Py_INCREF(WasmosSqliteError);              PyModule_AddObject(m, "Error",              WasmosSqliteError);
    Py_INCREF(WasmosSqliteAuthorizationErr);   PyModule_AddObject(m, "AuthorizationError", WasmosSqliteAuthorizationErr);
    Py_INCREF(WasmosSqliteOperationalErr);     PyModule_AddObject(m, "OperationalError",   WasmosSqliteOperationalErr);
    Py_INCREF(WasmosSqliteDataErr);            PyModule_AddObject(m, "DataError",          WasmosSqliteDataErr);
    Py_INCREF(WasmosSqliteIntegrityErr);       PyModule_AddObject(m, "IntegrityError",     WasmosSqliteIntegrityErr);
    Py_INCREF(WasmosSqliteProgrammingErr);     PyModule_AddObject(m, "ProgrammingError",   WasmosSqliteProgrammingErr);
    return m;
}
