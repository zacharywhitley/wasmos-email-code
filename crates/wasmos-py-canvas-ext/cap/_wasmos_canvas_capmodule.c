/* GENERATED-SHAPE: this file is hand-authored but strictly in the
 * form a `wit-js-bindgen --role cpython-ext` emitter would produce.
 * The emitter is a scoped follow-on arc; the two-layer architecture
 * (docs/design/two-layer-platform-interface.md) depends only on the
 * shape, not on whether a particular generator is currently
 * executing. Rules:
 *
 *   - No ergonomic sugar. One Python callable per WIT method; one-
 *     to-one marshalling. All Pythonic polish (context managers,
 *     properties, keyword args) lives in the Layer-2 wrapper at
 *     python/wasmos/canvas.py.
 *   - Resource handles cross the FFI as Python ints — the raw i32
 *     the component ABI uses. Lifetime is Layer 2's concern.
 *   - A WIT result::Err raises `_wasmos_canvas_cap.Error`; no
 *     per-domain exception subclasses (that's Layer 2).
 *
 * The pilot WIT (browser:canvas-min/canvas@0.1.0) has no fallible
 * ops (every method is `undefined`), so this cap only carries the
 * open/method/drop surface. A richer WIT with `result<_, E>` methods
 * would add raise_from_err paths analogous to _wasmos_sqlite_cap.
 */

#define PY_SSIZE_T_CLEAN
#include <Python.h>
#include <string.h>
#include <stdint.h>
#include "gen/wasmos_canvas_cap_import.h"

static PyObject *CanvasError = NULL;

/* ------------------------------------------------------------------ */
/* Static constructor                                                 */
/* ------------------------------------------------------------------ */

static PyObject *
cap_context_open(PyObject *self, PyObject *Py_UNUSED(args))
{
    browser_canvas_min_canvas_own_context_t ret =
        browser_canvas_min_canvas_static_context_open();
    return PyLong_FromLong(ret.__handle);
}

/* ------------------------------------------------------------------ */
/* Context methods                                                    */
/* ------------------------------------------------------------------ */

#define BORROW_FROM_HANDLE(h) \
    ((browser_canvas_min_canvas_borrow_context_t){ .__handle = (int32_t) (h) })

static PyObject *
cap_context_set_fill_style(PyObject *self, PyObject *args)
{
    long handle;
    const char *s; Py_ssize_t slen;
    if (!PyArg_ParseTuple(args, "ls#:set_fill_style", &handle, &s, &slen))
        return NULL;
    wasmos_canvas_cap_import_string_t v;
    v.len = (size_t) slen;
    v.ptr = (uint8_t *) PyMem_Malloc(v.len > 0 ? v.len : 1);
    if (!v.ptr) { PyErr_NoMemory(); return NULL; }
    if (slen > 0) memcpy(v.ptr, s, (size_t) slen);
    browser_canvas_min_canvas_method_context_set_fill_style(BORROW_FROM_HANDLE(handle), &v);
    Py_RETURN_NONE;
}

static PyObject *
cap_context_set_stroke_style(PyObject *self, PyObject *args)
{
    long handle;
    const char *s; Py_ssize_t slen;
    if (!PyArg_ParseTuple(args, "ls#:set_stroke_style", &handle, &s, &slen))
        return NULL;
    wasmos_canvas_cap_import_string_t v;
    v.len = (size_t) slen;
    v.ptr = (uint8_t *) PyMem_Malloc(v.len > 0 ? v.len : 1);
    if (!v.ptr) { PyErr_NoMemory(); return NULL; }
    if (slen > 0) memcpy(v.ptr, s, (size_t) slen);
    browser_canvas_min_canvas_method_context_set_stroke_style(BORROW_FROM_HANDLE(handle), &v);
    Py_RETURN_NONE;
}

static PyObject *
cap_context_set_line_width(PyObject *self, PyObject *args)
{
    long handle;
    double value;
    if (!PyArg_ParseTuple(args, "ld:set_line_width", &handle, &value)) return NULL;
    browser_canvas_min_canvas_method_context_set_line_width(BORROW_FROM_HANDLE(handle), value);
    Py_RETURN_NONE;
}

/* The four-coord rect ops share a shape — one macro keeps the
 * marshalling boring. */
#define RECT_METHOD(cap_name, c_name) \
    static PyObject * \
    cap_name(PyObject *self, PyObject *args) \
    { \
        long handle; \
        double x, y, w, h; \
        if (!PyArg_ParseTuple(args, "ldddd:" #cap_name, &handle, &x, &y, &w, &h)) \
            return NULL; \
        c_name(BORROW_FROM_HANDLE(handle), x, y, w, h); \
        Py_RETURN_NONE; \
    }

RECT_METHOD(cap_context_clear_rect,  browser_canvas_min_canvas_method_context_clear_rect)
RECT_METHOD(cap_context_fill_rect,   browser_canvas_min_canvas_method_context_fill_rect)
RECT_METHOD(cap_context_stroke_rect, browser_canvas_min_canvas_method_context_stroke_rect)

static PyObject *
cap_context_begin_path(PyObject *self, PyObject *args)
{
    long handle;
    if (!PyArg_ParseTuple(args, "l:begin_path", &handle)) return NULL;
    browser_canvas_min_canvas_method_context_begin_path(BORROW_FROM_HANDLE(handle));
    Py_RETURN_NONE;
}

static PyObject *
cap_context_move_to(PyObject *self, PyObject *args)
{
    long handle;
    double x, y;
    if (!PyArg_ParseTuple(args, "ldd:move_to", &handle, &x, &y)) return NULL;
    browser_canvas_min_canvas_method_context_move_to(BORROW_FROM_HANDLE(handle), x, y);
    Py_RETURN_NONE;
}

static PyObject *
cap_context_line_to(PyObject *self, PyObject *args)
{
    long handle;
    double x, y;
    if (!PyArg_ParseTuple(args, "ldd:line_to", &handle, &x, &y)) return NULL;
    browser_canvas_min_canvas_method_context_line_to(BORROW_FROM_HANDLE(handle), x, y);
    Py_RETURN_NONE;
}

static PyObject *
cap_context_stroke(PyObject *self, PyObject *args)
{
    long handle;
    if (!PyArg_ParseTuple(args, "l:stroke", &handle)) return NULL;
    browser_canvas_min_canvas_method_context_stroke(BORROW_FROM_HANDLE(handle));
    Py_RETURN_NONE;
}

/* ------------------------------------------------------------------ */
/* Resource drop                                                      */
/* ------------------------------------------------------------------ */

static PyObject *
cap_context_drop(PyObject *self, PyObject *args)
{
    long handle;
    if (!PyArg_ParseTuple(args, "l:context_drop", &handle)) return NULL;
    browser_canvas_min_canvas_own_context_t own = { .__handle = (int32_t) handle };
    browser_canvas_min_canvas_context_drop_own(own);
    Py_RETURN_NONE;
}

/* ------------------------------------------------------------------ */
/* Module                                                             */
/* ------------------------------------------------------------------ */

static PyMethodDef CapMethods[] = {
    {"context_open",     cap_context_open,       METH_NOARGS,  "static context.open() -> handle"},
    {"set_fill_style",   cap_context_set_fill_style,   METH_VARARGS, "set-fill-style(ctx, str)"},
    {"set_stroke_style", cap_context_set_stroke_style, METH_VARARGS, "set-stroke-style(ctx, str)"},
    {"set_line_width",   cap_context_set_line_width,   METH_VARARGS, "set-line-width(ctx, f64)"},
    {"clear_rect",       cap_context_clear_rect,  METH_VARARGS, "clear-rect(ctx, x, y, w, h)"},
    {"fill_rect",        cap_context_fill_rect,   METH_VARARGS, "fill-rect(ctx, x, y, w, h)"},
    {"stroke_rect",      cap_context_stroke_rect, METH_VARARGS, "stroke-rect(ctx, x, y, w, h)"},
    {"begin_path",       cap_context_begin_path,  METH_VARARGS, "begin-path(ctx)"},
    {"move_to",          cap_context_move_to,     METH_VARARGS, "move-to(ctx, x, y)"},
    {"line_to",          cap_context_line_to,     METH_VARARGS, "line-to(ctx, x, y)"},
    {"stroke",           cap_context_stroke,      METH_VARARGS, "stroke(ctx)"},
    {"context_drop",     cap_context_drop,        METH_VARARGS, "drop own<context>"},
    {NULL, NULL, 0, NULL}
};

static struct PyModuleDef capmodule = {
    PyModuleDef_HEAD_INIT, "_wasmos_canvas_cap", NULL, -1, CapMethods,
    NULL, NULL, NULL, NULL
};

PyMODINIT_FUNC
PyInit__wasmos_canvas_cap(void)
{
    PyObject *m = PyModule_Create(&capmodule);
    if (!m) return NULL;
    CanvasError = PyErr_NewException("_wasmos_canvas_cap.Error", NULL, NULL);
    if (!CanvasError) return NULL;
    Py_INCREF(CanvasError);
    PyModule_AddObject(m, "Error", CanvasError);
    return m;
}
