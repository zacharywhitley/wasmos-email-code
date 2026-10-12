"""wasmos.canvas — Pythonic Layer 2 over `_wasmos_canvas_cap`.

Pilot for the two-layer platform-interface architecture
(``docs/design/two-layer-platform-interface.md``). Everything in this
module is hand-authored ergonomics on top of the mechanical Layer-1
cap; the cap is treated as an implementation detail and never
surfaced to Python callers.

Idiomatic surface:

    from wasmos import canvas

    with canvas.open() as ctx:
        ctx.fill_style  = "#336699"
        ctx.stroke_style = "#aa0000"
        ctx.line_width  = 2.0

        ctx.clear_rect(0, 0, 100, 100)
        ctx.fill_rect(10, 10, w=50, h=30)
        ctx.stroke_rect(70, 10, w=20, h=20)

        with ctx.path() as p:
            p.move_to(10, 60)
            p.line_to(90, 60)
            p.stroke()

What Layer 2 adds over Layer 1:

- Context manager on the Context (releases the underlying resource).
- Path context manager (``with ctx.path() as p: ...``) grouping
  begin-path + the moves/lines before the final stroke/fill. The
  equivalent Layer-1 sequence is five explicit calls.
- Properties for stylistic attributes (``ctx.fill_style = "..."``
  reads as attribute assignment, not a setter method call).
- Keyword-argument variants for rectangle methods — the Layer-1
  tuple ``(x, y, w, h)`` can be passed positionally or with
  ``w=/h=`` keywords for readability.
- snake_case names (Layer 1 already uses them; this is where the
  convention is enforced for the public API).

What Layer 2 does NOT do:

- No new WIT calls. Every Python call maps to one Layer-1 call.
- No bypassing of ``_wasmos_canvas_cap``. If the pilot needs a
  method the cap doesn't expose, the cap gains the method; Layer 2
  does not reach around it.
"""

from __future__ import annotations

from contextlib import contextmanager
from typing import Iterator, Optional

import _wasmos_canvas_cap as _cap

Error = _cap.Error
"""Base exception raised when a Layer-1 call reports an error."""


class _Path:
    """Transient path builder. Issued via :meth:`Context.path`."""

    __slots__ = ("_handle",)

    def __init__(self, handle: int) -> None:
        self._handle = handle

    def move_to(self, x: float, y: float) -> "_Path":
        _cap.context_move_to(self._handle, float(x), float(y))
        return self

    def line_to(self, x: float, y: float) -> "_Path":
        _cap.context_line_to(self._handle, float(x), float(y))
        return self

    def stroke(self) -> None:
        _cap.context_stroke(self._handle)


class Context:
    """A 2D canvas context.

    Instances are produced by :func:`open`. Underlying Layer-1
    resource is released on :meth:`close` or at ``__exit__``.
    """

    __slots__ = ("_handle", "_closed")

    def __init__(self, handle: int) -> None:
        self._handle: Optional[int] = handle
        self._closed = False

    # -- stylistic attributes exposed as properties ------------------

    @property
    def fill_style(self) -> None:  # write-only mirror of the WIT attr
        raise AttributeError("fill_style is write-only on this Canvas surface")

    @fill_style.setter
    def fill_style(self, value: str) -> None:
        _cap.context_set_fill_style(self._require_handle(), str(value))

    @property
    def stroke_style(self) -> None:
        raise AttributeError("stroke_style is write-only on this Canvas surface")

    @stroke_style.setter
    def stroke_style(self, value: str) -> None:
        _cap.context_set_stroke_style(self._require_handle(), str(value))

    @property
    def line_width(self) -> None:
        raise AttributeError("line_width is write-only on this Canvas surface")

    @line_width.setter
    def line_width(self, value: float) -> None:
        _cap.context_set_line_width(self._require_handle(), float(value))

    # -- rect ops with positional-or-keyword width/height ------------

    def clear_rect(self, x: float, y: float, w: float = 0.0, h: float = 0.0) -> None:
        _cap.context_clear_rect(self._require_handle(), float(x), float(y), float(w), float(h))

    def fill_rect(self, x: float, y: float, w: float = 0.0, h: float = 0.0) -> None:
        _cap.context_fill_rect(self._require_handle(), float(x), float(y), float(w), float(h))

    def stroke_rect(self, x: float, y: float, w: float = 0.0, h: float = 0.0) -> None:
        _cap.context_stroke_rect(self._require_handle(), float(x), float(y), float(w), float(h))

    # -- path context manager ----------------------------------------

    @contextmanager
    def path(self) -> Iterator[_Path]:
        """Group a path sequence.

        ``begin_path`` is called on entry; the yielded :class:`_Path`
        issues the move/line ops; the caller invokes ``stroke`` (or a
        future ``fill``) inside the block.
        """
        _cap.context_begin_path(self._require_handle())
        yield _Path(self._require_handle())

    # -- lifecycle ---------------------------------------------------

    def _require_handle(self) -> int:
        if self._handle is None:
            raise Error("Canvas context is closed")
        return self._handle

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        if self._handle is not None:
            _cap.context_drop(self._handle)
            self._handle = None

    def __enter__(self) -> "Context":
        return self

    def __exit__(self, *_exc: object) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self.close()
        except Exception:
            pass


def open() -> Context:  # noqa: A001 — mirrors the WIT verb
    """Open a new Canvas 2D context (host-provided)."""
    return Context(_cap.context_open())  # static ctor stays `<res>_<name>`


__all__ = ["Context", "Error", "open"]
