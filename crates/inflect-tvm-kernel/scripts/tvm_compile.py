#!/usr/bin/env python3
"""Compile Inflect nano encoder + decoder ONNX to TVM AOT-shaped artifacts.

Milestone 9 sub-tasks 9.1 / 9.2. Reads
    <in_dir>/{encoder.onnx, decoder.onnx, config.json}
and produces
    <out_dir>/{encoder.so, decoder.so, config.json, compile-info.json}

For M9's provider-lives-natively decision (plan §3.1) we compile for
the host's native LLVM target rather than `wasm32-wasi`. Loading `.wasm`
modules from TVM's native runtime is not a supported path in TVM 0.25
(TVM's `runtime.load_module` for `.wasm` wants the abandoned
`tvm-rt-wasm`, plan §2.4). Native `.so` is what the M9 embedder
actually consumes.

## Encoder pre-pass: Range-limit rewrite

The nano encoder hits apache/tvm#20064 — `Range._impl_v12` rejects a
runtime `relax.Call` for the `limit` argument, no TVM-level user
workaround. See `docs/upstream-tvm/bug-3-range-runtime-call-limit.md`.

We work around it at the ONNX-graph level: `patch_encoder.py` replaces
each `Range` node's non-Constant limit with a `Constant` bounded by
the pinned `token_count` (token-axis Ranges) or `max_frame_count`
(frame-axis Ranges). Semantic is fixed-length buckets — always compute
up to the max, and downstream masking zeros positions past actual
duration. Correct for TTS with bounded utterances.

Bugs 1 and 2 (apache/tvm#20065, #20066) are dodged by the current
flags: bug 1 is folded away by `onnxsim` with pinned shapes, bug 2
never fires because we run `keep_params_in_input=False`. Only bug 3
needs the graph rewrite.

## Behavior on frontend failures

Both graphs are attempted. If either fails through the Relax ONNX
frontend, the failure is captured in `compile-info.json`'s `graphs.*.error`
field and the script continues with the other graph.

## Shape pinning

Inputs are pinned to concrete sizes via `onnxsim.simplify(..., overwrite_input_shapes=...)`
so `onnxsim` can constant-fold as much dynamic shape as possible. These
sizes are the M9 spike defaults; real deployments would either compile
a small set of shape buckets or wait for TVM's dynamic-shape story to
mature.

## Optional: MetaSchedule autotuning (`--tune`)

Default schedules leave a ~180x perf gap vs. ORT on the nano decoder.
Passing `--tune` runs MetaSchedule tuning (`tvm_tune.py`) on each
compiled graph before `compile_relax`, so the emitted `.so` uses the
tuned kernels instead of the DLight/default fallback.

Tuning caches per-graph JSON databases at
`<out_dir>/.tune-cache/<graph>/`. Rerunning `--tune` picks up prior
records — pass a larger `--trials` to keep tuning further, or delete
the cache to start over. When `--tune` is set, the compile target
gains `num-cores` (required by MetaSchedule's target checks) and the
resulting sidecar `tune-info.json` records what was tuned and with
what budget.

## Usage

    python tvm_compile.py <onnx-model-dir> <out-dir> \
        [--token-count N] [--frame-count N] \
        [--tune] [--trials N] [--trials-per-task N] \
        [--tune-strategy STR] [--tune-seed N]

The output directory is created if it doesn't exist. Existing files are
overwritten. `config.json` is copied byte-for-byte from the input.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
import time
import traceback
from pathlib import Path
from typing import Any

import onnx
import onnxsim
import tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx

# Sibling modules in the same scripts/ dir; ensure importable.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import patch_encoder  # noqa: E402
import tvm_tune  # noqa: E402


def _extract_shape(value_info: onnx.ValueInfoProto) -> list[int]:
    """Read a concrete rank-and-dims list from an ONNX ValueInfoProto.
    Any symbolic dim (e.g. one onnxsim didn't pin) becomes -1 so downstream
    tooling can flag it — a fully-pinned bundle should have no -1s."""
    ttype = value_info.type.tensor_type
    return [d.dim_value if d.HasField("dim_value") else -1 for d in ttype.shape.dim]


def compile_one(
    label: str,
    onnx_path: Path,
    out_path: Path,
    target: tvm.target.Target,
    overwrite_input_shapes: dict | None = None,
    keep_params_in_input: bool = False,
    tune_opts: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Compile one ONNX graph, export as `.so`, return metadata.

    `tune_opts` (optional): when provided, MetaSchedule tunes the module
    before compile. Expected keys:
      - "work_dir": Path — directory for the JSONDatabase + logs.
      - "max_trials_global": int — total trials budget across all tasks.
      - "max_trials_per_task": int | None — cap per task.
      - "strategy": str — MetaSchedule search strategy.
      - "seed": int | None
    """
    original_input_order = [i.name for i in onnx.load(str(onnx_path)).graph.input]
    result: dict[str, Any] = {
        "source_onnx": str(onnx_path),
        "source_bytes": onnx_path.stat().st_size,
        "output_so": str(out_path),
        "output_bytes": None,
        "nodes_source": None,
        "nodes_simplified": None,
        "opset": None,
        "frontend_seconds": None,
        "compile_seconds": None,
        "error": None,
        # Positional inputs Relax VM's `main` expects, with concrete
        # shapes captured after `onnxsim` pins them. Bridge auto-pads
        # smaller-actual inputs to these shapes at invoke time.
        "input_specs": None,
        "output_names": None,
        # Tuning metadata: null when --tune is off; populated when on
        # so downstream tooling can see which .so files came from tuned
        # DBs. Only "tuned": true/false is load-bearing for graph-io.json;
        # richer info lives here in compile-info.json.
        "tuned": False,
        "tune": None,
    }

    print(f"[{label}] loading {onnx_path.name}")
    model = onnx.load(str(onnx_path))
    result["opset"] = model.opset_import[0].version
    result["nodes_source"] = len(model.graph.node)
    print(
        f"[{label}] opset={result['opset']} ir_version={model.ir_version} "
        f"nodes={result['nodes_source']}"
    )

    if overwrite_input_shapes:
        print(f"[{label}] onnxsim with pinned shapes {overwrite_input_shapes}")
        try:
            model, ok = onnxsim.simplify(
                model,
                overwrite_input_shapes=overwrite_input_shapes,
            )
            if not ok:
                result["error"] = "onnxsim.simplify: check failed"
                print(f"[{label}] SKIP: onnxsim reported check failure")
                return result
            result["nodes_simplified"] = len(model.graph.node)
            result["output_names"] = [o.name for o in model.graph.output]
            print(f"[{label}] simplified nodes: {result['nodes_simplified']}")
        except Exception as e:  # noqa: BLE001
            result["error"] = f"onnxsim.simplify raised: {e}"
            print(f"[{label}] SKIP: {result['error']}")
            return result

    if result["output_names"] is None:
        result["output_names"] = [o.name for o in model.graph.output]

    # Capture concrete input shapes from the (possibly simplified) model,
    # preserving the caller-facing positional order the original ONNX
    # declared. onnxsim may drop constant-folded inputs; those still get
    # listed here with whatever shape was pinned so the bridge knows
    # (even if the model no longer takes them — the bridge sees an
    # extra positional and errors clearly).
    inputs_by_name = {i.name: i for i in model.graph.input}
    result["input_specs"] = [
        {
            "name": n,
            "shape": _extract_shape(inputs_by_name[n]) if n in inputs_by_name else [],
        }
        for n in original_input_order
        if n in inputs_by_name
    ]

    print(f"[{label}] onnx -> relax")
    try:
        t0 = time.perf_counter()
        mod = from_onnx(model, keep_params_in_input=keep_params_in_input)
        result["frontend_seconds"] = round(time.perf_counter() - t0, 3)
        print(f"[{label}] onnx -> relax: {result['frontend_seconds']}s")
    except Exception as e:  # noqa: BLE001
        tb = traceback.format_exc(limit=3)
        result["error"] = f"from_onnx raised: {e!r}\n{tb}"
        print(f"[{label}] SKIP frontend: {e}")
        return result

    # --- Optional tuning step -----------------------------------------
    tuned_db = None
    if tune_opts is not None:
        try:
            tuned_db, tune_info = tvm_tune.tune_module(
                label=label,
                mod=mod,
                target=target,
                work_dir=Path(tune_opts["work_dir"]),
                max_trials_global=tune_opts["max_trials_global"],
                max_trials_per_task=tune_opts.get("max_trials_per_task"),
                strategy=tune_opts.get("strategy", "evolutionary"),
                seed=tune_opts.get("seed"),
                cost_model=tune_opts.get("cost_model", "xgb"),
            )
            result["tune"] = tune_info
            result["tuned"] = tune_info.get("records", 0) > 0
        except Exception as e:  # noqa: BLE001
            tb = traceback.format_exc(limit=3)
            result["error"] = f"tune_module raised: {e!r}\n{tb}"
            print(f"[{label}] SKIP tune: {e}")
            return result

    # --- Compile ------------------------------------------------------
    print(f"[{label}] relax -> compile{' (tuned)' if tuned_db is not None else ''}")
    try:
        t0 = time.perf_counter()
        if tuned_db is not None:
            ex = tvm_tune.compile_with_database(mod, target, tuned_db)
        else:
            ex = tvm.compile(mod, target)
        result["compile_seconds"] = round(time.perf_counter() - t0, 3)
        print(f"[{label}] relax -> compile: {result['compile_seconds']}s")
    except Exception as e:  # noqa: BLE001
        tb = traceback.format_exc(limit=3)
        result["error"] = f"tvm.compile raised: {e!r}\n{tb}"
        print(f"[{label}] SKIP compile: {e}")
        return result

    print(f"[{label}] export_library -> {out_path}")
    try:
        ex.export_library(str(out_path))
        result["output_bytes"] = out_path.stat().st_size
        print(f"[{label}] size: {result['output_bytes']} bytes")
    except Exception as e:  # noqa: BLE001
        result["error"] = f"export_library raised: {e!r}"
        print(f"[{label}] SKIP export: {e}")
        return result

    return result


def compile_bundle(
    model_dir: Path,
    out_dir: Path,
    token_count: int,
    frame_count: int,
    tune: bool = False,
    trials: int = 200,
    trials_per_task: int | None = None,
    tune_strategy: str = "evolutionary",
    tune_seed: int | None = None,
    tune_cost_model: str = "xgb",
    num_cores: int = 8,
) -> int:
    encoder_onnx = model_dir / "encoder.onnx"
    decoder_onnx = model_dir / "decoder.onnx"
    config_json = model_dir / "config.json"
    for req in (encoder_onnx, decoder_onnx, config_json):
        if not req.exists():
            print(f"missing input: {req}")
            return 2

    out_dir.mkdir(parents=True, exist_ok=True)

    # Target selection.
    # - Untuned path historically used bare "llvm" (auto-detects mtriple);
    #   we preserve that for zero-diff bit-comparability on the fast path.
    # - Tuned path *must* declare `num-cores` — MetaSchedule's TuneContext
    #   errors out with `Target does not have attribute "num-cores"` if it
    #   isn't set. Dict form is the 0.25 replacement for the removed
    #   `"llvm -num-cores N"` CLI form.
    if tune:
        target = tvm.target.Target({"kind": "llvm", "num-cores": num_cores})
    else:
        target = tvm.target.Target("llvm")

    info: dict[str, Any] = {
        "tvm_version": tvm.__version__,
        "target": str(target),
        "shape_pinning": {
            "encoder": {"tokens": [1, token_count], "lengths": [1], "length_scale": []},
            "decoder": {"z_p": [1, 128, frame_count], "y_mask": [1, 1, frame_count]},
        },
        "encoder_range_rewrite": {
            "token_count": token_count,
            "max_frame_count": frame_count,
            "bug": "apache/tvm#20064",
        },
        "tuning": {
            "enabled": tune,
            "max_trials_global": trials if tune else None,
            "max_trials_per_task": trials_per_task if tune else None,
            "strategy": tune_strategy if tune else None,
            "seed": tune_seed if tune else None,
            "cost_model": tune_cost_model if tune else None,
            "cache_dir": str(out_dir / ".tune-cache") if tune else None,
        },
        "graphs": {},
    }

    # Encoder pre-pass: rewrite Range-limit runtime Calls into Constants
    # bounded by the pinned counts (bug 3 workaround). Emits a sibling
    # `.patched.onnx` in out_dir for auditability.
    encoder_patched = out_dir / "encoder.patched.onnx"
    print(f"[encoder] range-limit rewrite -> {encoder_patched.name}")
    patch_encoder.patch(encoder_onnx, encoder_patched, token_count, frame_count)

    def _tune_opts(graph_name: str) -> dict[str, Any] | None:
        if not tune:
            return None
        return {
            "work_dir": out_dir / ".tune-cache" / graph_name,
            "max_trials_global": trials,
            "max_trials_per_task": trials_per_task,
            "strategy": tune_strategy,
            "seed": tune_seed,
            "cost_model": tune_cost_model,
        }

    info["graphs"]["encoder"] = compile_one(
        "encoder",
        encoder_patched,
        out_dir / "encoder.so",
        target,
        overwrite_input_shapes=info["shape_pinning"]["encoder"],
        keep_params_in_input=False,
        tune_opts=_tune_opts("encoder"),
    )

    # Decoder: compiles cleanly with pinned frame_count. Dominated by
    # ConvTranspose; on TVM 0.25 default schedules the numerics come out
    # matching ONNX Runtime within the M5 tolerance band (verify in 9.6).
    info["graphs"]["decoder"] = compile_one(
        "decoder",
        decoder_onnx,
        out_dir / "decoder.so",
        target,
        overwrite_input_shapes=info["shape_pinning"]["decoder"],
        keep_params_in_input=False,
        tune_opts=_tune_opts("decoder"),
    )

    shutil.copy(config_json, out_dir / "config.json")
    print(f"copied {config_json.name} to {out_dir / 'config.json'}")

    with (out_dir / "compile-info.json").open("w") as f:
        json.dump(info, f, indent=2)
    print(f"wrote {out_dir / 'compile-info.json'}")

    # graph-io.json: caller-facing tensor specs in positional order.
    # Relax VM's `main` takes positional args; the kernel/bridge use
    # this sidecar for both ordering (input_specs list order) and shape-
    # awareness (bridge auto-pads inputs to the declared shape). Also
    # includes a small `tuned` bool per graph so downstream tooling can
    # see whether the .so came from a tuned DB without opening the
    # richer compile-info.json.
    graph_io = {
        name: {
            "inputs": g["input_specs"] or [],
            "outputs": g["output_names"] or [],
            "tuned": bool(g.get("tuned", False)),
        }
        for name, g in info["graphs"].items()
        if g["output_bytes"] is not None
    }
    with (out_dir / "graph-io.json").open("w") as f:
        json.dump(graph_io, f, indent=2)
    print(f"wrote {out_dir / 'graph-io.json'}")

    # tune-info.json: extracted view of the tuning fields from
    # compile-info.json — narrower, easier for humans/CI to grep for
    # "did this bundle come from a tuned build, and what budget". Written
    # regardless of --tune so consumers get a stable schema (fields are
    # nulled out when tuning is off).
    tune_info = {
        "enabled": tune,
        "target": str(target),
        "budget": {
            "max_trials_global": trials if tune else None,
            "max_trials_per_task": trials_per_task if tune else None,
            "strategy": tune_strategy if tune else None,
            "seed": tune_seed if tune else None,
            "cost_model": tune_cost_model if tune else None,
        },
        "cache_dir": str(out_dir / ".tune-cache") if tune else None,
        "graphs": {
            name: {
                "tuned": bool(g.get("tuned", False)),
                # tune sub-dict is null when tuning didn't run (untuned
                # build, or the graph errored before tuning); populated
                # otherwise with tasks_extracted / records / tune_seconds.
                "tune": g.get("tune"),
            }
            for name, g in info["graphs"].items()
        },
    }
    with (out_dir / "tune-info.json").open("w") as f:
        json.dump(tune_info, f, indent=2)
    print(f"wrote {out_dir / 'tune-info.json'}")

    # Exit-code shape: 0 = both succeeded, 1 = at least one failed, 2 = input
    # missing (already handled above). Even on 1, the info-json is written,
    # the successful `.so` is exported, and the M9 completion doc records
    # the state.
    failed = [g for g, r in info["graphs"].items() if r["error"] is not None]
    if failed:
        print(f"NOTE: graph(s) failed: {failed}")
        return 1
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("model_dir", type=Path)
    ap.add_argument("out_dir", type=Path)
    ap.add_argument("--token-count", type=int, default=256,
                    help="static token_count for encoder shape pinning (default 256; "
                         "callers with shorter inputs get zero-padded by the bridge)")
    ap.add_argument("--frame-count", type=int, default=1024,
                    help="static frame_count for encoder+decoder shape pinning "
                         "(default 1024 — comfortable envelope for typical utterances; "
                         "decoder output truncated by the bridge via y_mask)")
    ap.add_argument("--tune", action="store_true",
                    help="run MetaSchedule autotuning before compile. Off by default "
                         "so quick-iteration compile stays fast; on when you want "
                         "the .so to embed tuned kernels.")
    ap.add_argument("--trials", type=int, default=200,
                    help="total MetaSchedule trials budget across all tasks per graph. "
                         "Only used when --tune is set. 200 is the M9 spike floor for "
                         "a measurable decoder speedup; 1000-2000 approaches "
                         "well-tuned. (default 200)")
    ap.add_argument("--trials-per-task", type=int, default=None,
                    help="per-task cap on tuning trials. None = task scheduler "
                         "distributes globally. (default None)")
    ap.add_argument("--tune-strategy", type=str, default="evolutionary",
                    choices=["evolutionary", "replay-trace", "replay-func"],
                    help="MetaSchedule search strategy. `evolutionary` is the 0.25 "
                         "default and works on CPU targets. (default evolutionary)")
    ap.add_argument("--tune-seed", type=int, default=None,
                    help="random seed for the MetaSchedule search. Same seed + same "
                         "cache dir + same input graph replays deterministically.")
    ap.add_argument("--tune-cost-model", type=str, default="xgb",
                    choices=["xgb", "mlp", "random"],
                    help="MetaSchedule cost model. `xgb` needs the `xgboost` "
                         "package; `mlp` needs pytorch; `random` has no ML dep. "
                         "Both `xgb` and `mlp` auto-fall-back to `random` when "
                         "their package isn't importable. (default xgb)")
    ap.add_argument("--num-cores", type=int, default=8,
                    help="physical core count for the LLVM target when --tune is on. "
                         "Required by MetaSchedule's `TuneContext` sanity check; "
                         "ignored on the untuned path (target stays bare `llvm`).")
    args = ap.parse_args()

    return compile_bundle(
        args.model_dir,
        args.out_dir,
        args.token_count,
        args.frame_count,
        tune=args.tune,
        trials=args.trials,
        trials_per_task=args.trials_per_task,
        tune_strategy=args.tune_strategy,
        tune_seed=args.tune_seed,
        tune_cost_model=args.tune_cost_model,
        num_cores=args.num_cores,
    )


if __name__ == "__main__":
    sys.exit(main())
