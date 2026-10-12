"""WasmOS Python surface.

Submodules:
    wasmos.sqlite   SQLite over the native WasmOS SqliteService
                    (wasmos:sqlite/session@1.0.0 +
                    wasmos:data/result-set@1.0.0).

The package name is a namespace for Python modules that are backed by
WasmOS native services and governed by WasmOS's capability-check
machinery (AuthorizedHostCall + CapabilityPolicy). Each submodule
presents an API shaped for Python developers (DB-API 2.0 for
``sqlite``), with WasmOS authority enforced at the WIT boundary
underneath — not something the Python caller invokes directly.
"""

__all__ = ["sqlite"]
