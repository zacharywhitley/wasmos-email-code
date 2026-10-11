#!/usr/bin/env python3
"""One-shot Relax VM invocation over stdin/stdout.

The Milestone 9 subprocess bridge from `crates/inflect-tvm-kernel/`.
Same shape as the M5 Node phonemizer shell-out: proves the semantic
pipeline works with real TVM inference before the native
`TVMFFIFunctionCall` wiring lands (M9 completion §5 followup #2).

Reads a single JSON request from stdin, runs one graph on one bundle,
writes a single JSON response to stdout, exits.

## Request

    {
      "model_dir": "/path/to/nano-tvm",
      "graph": "encoder" | "decoder",
      "inputs": [
        {"name": "tokens", "shape": [1, 64], "dtype": "int64", "data_b64": "..."},
        ...
      ]
    }

Order of `inputs` may be arbitrary; this script reorders to match
`graph-io.json`'s declared positional order for the requested graph.

## Response

Success:
    {
      "outputs": [
        {"name": "m_p_expanded", "shape": [...], "dtype": "float32", "data_b64": "..."},
        ...
      ]
    }

Error (exit code 1):
    {"error": "message"}

## Timing logging (opt-in)

Setting `INFLECT_TVM_TIMING_LOG=/path/to/log.jsonl` in the environment
appends one JSON line per invocation with graph name, `.so` path, and
`vm_main_seconds` — used by the autotuning verification path to record
per-graph decoder time before and after tuning without changing the
subprocess wire format the Rust kernel depends on.
"""

from __future__ import annotations

import base64
import json
import os
import sys
import time
from pathlib import Path

import numpy as np
import tvm
from tvm.relax import VirtualMachine
from tvm.runtime import load_module

# When set, per-invocation timings are appended as JSONL lines to this
# path. Used by autotuning verification / benchmark scripts to record
# graph-level inference time without changing the subprocess wire
# format that the Rust kernel depends on.
TIMING_LOG_ENV = "INFLECT_TVM_TIMING_LOG"

DTYPE_TO_NUMPY = {
    "float32": np.float32,
    "float16": np.float16,
    "int64": np.int64,
    "int32": np.int32,
    "uint8": np.uint8,
    "int8": np.int8,
}


def _numpy_to_tvm(arr, dev):
    t = tvm.runtime.empty(arr.shape, str(arr.dtype), dev)
    t.copyfrom(arr)
    return t


def _decode_tensor(spec: dict) -> np.ndarray:
    dtype = DTYPE_TO_NUMPY[spec["dtype"]]
    raw = base64.b64decode(spec["data_b64"])
    arr = np.frombuffer(raw, dtype=dtype).reshape(spec["shape"])
    # frombuffer returns read-only memory; copy so downstream code can
    # write if it wants to (also decouples from the request bytes).
    return arr.copy()


def _encode_tensor(name: str, arr: np.ndarray) -> dict:
    return {
        "name": name,
        "shape": list(arr.shape),
        "dtype": str(arr.dtype),
        "data_b64": base64.b64encode(arr.tobytes()).decode("ascii"),
    }


def _maybe_log_timing(graph: str, seconds: float, so_path: Path) -> None:
    """Append one JSONL record with the wall time of the VM call.

    Only fires when `INFLECT_TVM_TIMING_LOG` is set. Best-effort: any I/O
    error is swallowed to keep the inference path robust.
    """
    log_path = os.environ.get(TIMING_LOG_ENV)
    if not log_path:
        return
    try:
        record = {
            "graph": graph,
            "so": str(so_path),
            "vm_main_seconds": seconds,
            "timestamp": time.time(),
        }
        with open(log_path, "a") as f:
            f.write(json.dumps(record) + "\n")
    except Exception:  # noqa: BLE001
        pass


def _pad_to_expected(name: str, arr: np.ndarray, expected: list) -> np.ndarray:
    """Pad `arr` up to `expected` shape. Rank must match; each dim must
    be <= expected (padding always grows). Raises if any dim already exceeds
    the compiled shape — that's a compile/bundle mismatch, not a runtime fix.

    For `z_p` the last (frame) axis is filled by reflection (numpy
    ``mode="reflect"``) instead of zero — the Mitigation A implementation
    from ``docs/tvm-boundary-artifact.md`` §4. Empirical measurement
    finds the reflect fill lands but doesn't reduce the artifact on the
    current decoder because a ``Mul(*, y_mask)`` step still zeros the
    padded tail before the ConvTranspose stack sees it. Retained anyway
    for parity with the native path and forward-compatibility with any
    future decoder rewrite that removes the pre-conv mask multiply. All
    other inputs (``y_mask``, ``tokens``, ``lengths``, ``length_scale``)
    stay zero-padded."""
    if list(arr.shape) == expected:
        return arr
    if arr.ndim != len(expected):
        raise RuntimeError(
            f"input '{name}' rank {arr.ndim} != expected {len(expected)} "
            f"(actual {list(arr.shape)}, expected {expected})"
        )
    pad_widths = []
    for d, (actual, target) in enumerate(zip(arr.shape, expected)):
        if actual > target:
            raise RuntimeError(
                f"input '{name}' dim {d} = {actual} > compiled bundle's {target}; "
                f"recompile with larger dims or use a bigger bundle"
            )
        pad_widths.append((0, target - actual))
    if name != "z_p":
        return np.pad(arr, pad_widths, mode="constant", constant_values=0)
    # For z_p: zero-pad all axes except the last, then reflect-pad the
    # last (frame) axis. Two-pass keeps the semantics per-axis explicit
    # without depending on numpy's per-axis mode selectors.
    outer_pads = list(pad_widths[:-1]) + [(0, 0)]
    if any(w != (0, 0) for w in outer_pads):
        arr = np.pad(arr, outer_pads, mode="constant", constant_values=0)
    frame_pad = pad_widths[-1]
    if frame_pad == (0, 0):
        return arr
    # numpy's "reflect" mode requires the source axis length > 1; fall
    # back to zero-fill for the degenerate 0/1-frame case (which never
    # occurs on the decoder path).
    if arr.shape[-1] <= 1:
        return np.pad(arr, [(0, 0)] * (arr.ndim - 1) + [frame_pad],
                      mode="constant", constant_values=0)
    return np.pad(arr, [(0, 0)] * (arr.ndim - 1) + [frame_pad],
                  mode="reflect")


def run(request: dict) -> dict:
    model_dir = Path(request["model_dir"])
    graph = request["graph"]

    graph_io_path = model_dir / "graph-io.json"
    if not graph_io_path.exists():
        raise RuntimeError(
            f"missing graph-io.json in {model_dir}; regenerate the bundle "
            "via crates/inflect-tvm-kernel/scripts/tvm_compile.py"
        )
    graph_io = json.loads(graph_io_path.read_text())
    if graph not in graph_io:
        raise RuntimeError(
            f"graph '{graph}' not in graph-io.json; available: {sorted(graph_io.keys())}"
        )
    input_specs = graph_io[graph]["inputs"]
    output_order = graph_io[graph]["outputs"]
    input_order = [spec["name"] for spec in input_specs]

    so_path = model_dir / f"{graph}.so"
    if not so_path.exists():
        raise RuntimeError(
            f"missing {graph}.so in {model_dir}; regenerate the bundle "
            "(or the graph failed to compile — see compile-info.json)"
        )

    by_name: dict[str, np.ndarray] = {}
    for spec in request["inputs"]:
        by_name[spec["name"]] = _decode_tensor(spec)

    missing = [n for n in input_order if n not in by_name]
    if missing:
        raise RuntimeError(
            f"graph '{graph}' expects inputs {input_order}; missing {missing}"
        )

    # Pad each actual input up to the compiled shape (fixed-length buckets:
    # one bundle handles any input at-or-below its compile-time dims).
    # Encoders internally mask past `lengths`; decoders receive already-
    # padded z_p / y_mask from the guest (which computed them from the
    # padded encoder output), so this loop is a no-op for the decoder in
    # practice.
    padded: dict[str, np.ndarray] = {}
    for spec in input_specs:
        arr = by_name[spec["name"]]
        expected = spec.get("shape", list(arr.shape))
        padded[spec["name"]] = _pad_to_expected(spec["name"], arr, expected)

    dev = tvm.cpu()
    lib = load_module(str(so_path))
    vm = VirtualMachine(lib, dev)

    positional = [_numpy_to_tvm(padded[n], dev) for n in input_order]
    t_call = time.perf_counter()
    result = vm["main"](*positional)
    # Force any deferred device kernels to finish before we stop the
    # clock. `dev.sync()` is a no-op on CPU-only builds but keeps this
    # timing accurate if a future graph runs partly on an accelerator.
    try:
        dev.sync()
    except Exception:  # noqa: BLE001
        pass
    invoke_seconds = time.perf_counter() - t_call
    _maybe_log_timing(graph, invoke_seconds, so_path)

    # Relax `main` returns a single Tensor for single-output graphs and an
    # ADT (Array) for multi-output. Normalize to a list.
    try:
        results = [r.numpy() for r in result]
    except TypeError:
        results = [result.numpy()]

    if len(results) != len(output_order):
        raise RuntimeError(
            f"graph '{graph}' produced {len(results)} outputs; graph-io.json "
            f"declares {len(output_order)} ({output_order})"
        )

    # Shape-generality reconciliation. The guest sampled noise for the
    # M5 bit-exact path assuming ORT-native (actual_frames) encoder
    # output shape. If we return TVM's compile-time-padded outputs, the
    # guest's seeded RNG advances differently and every downstream
    # sample diverges. So the bridge normalizes to ORT-native shapes at
    # the seam:
    #
    #   - encoder: truncate all outputs along the frame axis to
    #     actual_frames (= sum(y_mask output)), so the guest sees the
    #     same shapes it would from ORT.
    #   - decoder: caller (guest) already passed shape-normalized
    #     inputs; auto-pad brought them back up to compile shape; now
    #     truncate the waveform output to match.
    results_by_name = dict(zip(output_order, results))

    if graph == "encoder" and "y_mask" in results_by_name:
        y_mask_out = results_by_name["y_mask"]  # shape [1, 1, frame_count]
        actual_frames = int(y_mask_out.sum())
        for out_name, arr in list(results_by_name.items()):
            # Truncate the frame-axis (last dim) on every encoder output
            # whose last dim matches the compiled frame_count.
            if arr.shape[-1] == y_mask_out.shape[-1]:
                results_by_name[out_name] = arr[..., :actual_frames]

    if graph == "decoder" and "y_mask" in padded and "waveform" in results_by_name:
        y_mask = padded["y_mask"]  # shape [1, 1, frame_count]
        wf = results_by_name["waveform"]  # shape [1, 1, samples]
        actual_frames = int(y_mask.sum())
        frame_count = y_mask.shape[-1]
        if wf.shape[-1] % frame_count != 0:
            raise RuntimeError(
                f"waveform samples {wf.shape[-1]} not a multiple of frame_count {frame_count}; "
                "unexpected decoder output shape"
            )
        hop = wf.shape[-1] // frame_count
        actual_samples = actual_frames * hop
        results_by_name["waveform"] = wf[..., :actual_samples]

    return {
        "outputs": [
            _encode_tensor(n, results_by_name[n]) for n in output_order
        ]
    }


def main() -> int:
    try:
        request = json.load(sys.stdin)
    except json.JSONDecodeError as e:
        json.dump({"error": f"invalid stdin JSON: {e}"}, sys.stdout)
        return 1

    try:
        response = run(request)
    except Exception as e:  # noqa: BLE001
        json.dump({"error": f"{type(e).__name__}: {e}"}, sys.stdout)
        return 1

    json.dump(response, sys.stdout)
    return 0


if __name__ == "__main__":
    sys.exit(main())
