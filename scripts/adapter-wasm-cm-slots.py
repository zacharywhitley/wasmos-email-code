#!/usr/bin/env python3
"""Emit the slot-order manifest for a componentized adapter-wasm-cm.wasm.

Reads the JSON dump produced by `wasm-tools component wit --json` on
stdin and writes a manifest describing the WIT-declared function order
for every interface the component IMPORTS from the `wasmos:host` and
`wasmcm:host` namespaces. The manifest is the authoritative
`(interfaceName, functionName, funcIdx)` triple set that a downstream
Component-Model host (e.g. the JVM Endive `ProviderRouter`) uses to
route incoming `hostCall(providerHandle, funcIdx, argFrame)`
invocations to typed handlers without hard-coding slot indices in
Java.

The slot index for an interface is the position of the function in
`interface.functions` as emitted by `wit-parser` when it lowers the
component's declared imports — which is the WIT declaration order the
built binary embeds. It stays stable across rebuilds as long as the
adapter's source WIT for that interface is unchanged.

Usage:

    wasm-tools component wit --json path/to/adapter_wasm_cm.component.wasm \
        | scripts/adapter-wasm-cm-slots.py \
        > dist/adapter-wasm-cm.slots.json

Or the equivalent one-shot recipe in `just dist-adapter-wasm-cm`.
"""

from __future__ import annotations

import json
import sys
from typing import Any


# Only surfaces that Layer-1 hosts (JVM, JS, wasmtime, WAMR)
# implement need slot manifests. Runtime-facing exports and
# type-only interfaces are irrelevant for the ProviderRouter
# wire, so they stay out of the manifest.
IMPORTED_HOST_NAMESPACES = ("wasmos:host", "wasmcm:host")


def _pkg_qualified(pkg: dict[str, Any]) -> str:
    name = pkg["name"]
    version = pkg.get("version")
    return f"{name}@{version}" if version else name


def build_manifest(wit: dict[str, Any]) -> dict[str, Any]:
    packages = wit["packages"]
    interfaces_out: list[dict[str, Any]] = []
    for iface in wit["interfaces"]:
        # Skip type-only interfaces (empty function table).
        if not iface.get("functions"):
            continue
        pkg = packages[iface["package"]]
        pkg_qual = _pkg_qualified(pkg)
        if not any(pkg_qual.startswith(ns + "@") or pkg_qual == ns for ns in IMPORTED_HOST_NAMESPACES):
            continue
        iface_pkg_prefix, _, version_tail = pkg_qual.partition("@")
        # Endive's ImportSatisfaction.interfaceName uses `pkg/iface@ver`
        # (e.g. `wasmos:host/timers@0.1.0`). Match that shape.
        interface_name = f"{iface_pkg_prefix}/{iface['name']}"
        if version_tail:
            interface_name = f"{interface_name}@{version_tail}"
        slots = []
        for slot_idx, fn_name in enumerate(iface["functions"].keys()):
            slots.append({"funcIdx": slot_idx, "name": fn_name})
        interfaces_out.append({"name": interface_name, "slots": slots})
    interfaces_out.sort(key=lambda i: i["name"])
    return {
        "$schema": "wasmos-adapter-slots/v1",
        "adapter": "adapter-wasm-cm",
        "artifact": "adapter-wasm-cm.component.wasm",
        "notes": (
            "funcIdx is the WIT-declared function position within the "
            "interface, as embedded in the built component. Downstream "
            "hosts route (providerHandle, funcIdx) -> typed handler "
            "using these slots."
        ),
        "interfaces": interfaces_out,
    }


def main() -> int:
    wit = json.load(sys.stdin)
    manifest = build_manifest(wit)
    json.dump(manifest, sys.stdout, indent=2)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
