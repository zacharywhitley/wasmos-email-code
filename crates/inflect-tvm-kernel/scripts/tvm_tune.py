#!/usr/bin/env python3
"""Run MetaSchedule tuning on a Relax IRModule and persist the JSON database.

Milestone 9 §5 followup #4. Autotuning is where TVM's performance win
lives; on default schedules the nano decoder runs ~180x slower than the
ORT reference for the same graph. MetaSchedule tunes each fused TIR task
against a caller-supplied trials budget and stores measurement records
that `compile_relax` then consumes to lower the graph with tuned
schedules instead of the generic fallback.

## Scope

This module is a helper — `tvm_compile.py --tune` is the top-level entry
point. The function `tune_module(...)` takes a Relax `IRModule` already
brought through `from_onnx(...)`, runs MetaSchedule tuning, and returns
a persisted `JSONDatabase` sitting at `<work_dir>/`.

`prepare_for_tuning(mod, target)` runs the same preparation passes that
`compile_relax` runs before task extraction — LegalizeOps + FuseOps +
FuseTIR — so extracted task keys match at compile time.

## TVM 0.25.0 API notes

- Entry point lives at `tvm.s_tir.meta_schedule.relax_integration.tune_relax`
  (not `tvm.meta_schedule.*` — the module was moved under `s_tir/` in
  the 0.25 release).
- Task extraction needs Legalize+FuseOps+FuseTIR-prepared IRModule;
  raw `from_onnx` output extracts 0 tasks.
- Target *must* declare `num-cores` (dict form
  `{"kind": "llvm", "num-cores": N}` — the old
  `"llvm -num-cores N"` CLI form was removed).
- `LocalBuilder` needs `cloudpickle` in the process for the popen worker
  pool sanity check to pass.
- The default cost model is `"xgb"`, which requires the `xgboost` Python
  package. When it's missing tuning still runs but every candidate-score
  step raises `ModuleNotFoundError` — this module auto-falls-back to
  `"random"` (no ML dependency) when xgboost isn't importable so
  tuning still produces a usable DB.

## Resume semantics

`JSONDatabase` is content-addressed by workload hash. Re-runs against
the same `work_dir` reload prior tuning records (via `allow_missing=True`)
and only measure new trials for tasks whose budget hasn't been reached.
Deleting `<work_dir>/database_tuning_record.json` forces a full retune.
"""

from __future__ import annotations

import time
from pathlib import Path
from typing import Any

import tvm
from tvm import relax
from tvm.ir import IRModule
from tvm.relax import pipeline as relax_pipeline_mod
from tvm.s_tir.meta_schedule.database import JSONDatabase
from tvm.s_tir.meta_schedule.relax_integration import (
    compile_relax,
    extract_tasks,
    tune_relax,
)


def prepare_for_tuning(mod: IRModule, target: tvm.target.Target) -> IRModule:
    """Apply the same passes `compile_relax` runs before task extraction.

    Without this, `extract_tasks` sees 0 tasks — task extraction operates
    on fused TIR PrimFuncs, and the raw ONNX-frontend output is high-level
    Relax operators (`relax.op.matmul`, `relax.op.conv1d`, ...) that haven't
    been lowered yet.

    Kept explicitly separate from `tune_module` so callers can inspect the
    prepared module (e.g. to count tasks before spending trials budget).
    """
    try:
        dispatch_passes = relax_pipeline_mod.library_dispatch_passes(target)
    except (ValueError, AttributeError):
        dispatch_passes = []

    fuse_seq = [
        *dispatch_passes,
        relax.transform.LegalizeOps(),
        relax.transform.AnnotateTIROpPattern(),
        relax.transform.FoldConstant(),
        relax.transform.FuseOps(),
        relax.transform.FuseTIR(),
    ]
    with target, tvm.transform.PassContext(opt_level=3):
        return tvm.transform.Sequential(fuse_seq)(mod)


def count_tasks(mod: IRModule, target: tvm.target.Target) -> int:
    """Return the number of tasks MetaSchedule would extract.

    Uses the same code path as `tune_relax` internally; caller can gate
    on this to skip tuning when there's nothing to tune (all ops
    library-dispatched, or the graph has no schedulable TIR).
    """
    prepared = prepare_for_tuning(mod, target)
    return len(extract_tasks(prepared, target))


def _resolve_cost_model(requested: str) -> str:
    """Return `requested` if we can honor it, else the safest available fallback.

    Guards against the "xgboost isn't installed" trap: MetaSchedule's default
    scoring model is XGB, and picking it when the package is missing kills
    tuning ~an hour in.
    """
    if requested == "xgb":
        try:
            import xgboost  # noqa: F401
            return "xgb"
        except ImportError:
            print("[tvm_tune] xgboost not importable, falling back to cost_model='random'")
            return "random"
    if requested == "mlp":
        try:
            import torch  # noqa: F401
            return "mlp"
        except ImportError:
            print("[tvm_tune] pytorch not importable, falling back to cost_model='random'")
            return "random"
    return requested


def tune_module(
    label: str,
    mod: IRModule,
    target: tvm.target.Target,
    work_dir: Path,
    max_trials_global: int,
    max_trials_per_task: int | None = None,
    strategy: str = "evolutionary",
    seed: int | None = None,
    cost_model: str = "xgb",
) -> tuple[JSONDatabase, dict[str, Any]]:
    """Run MetaSchedule tuning on `mod`. Returns (db, info).

    Params
    ------
    label
        Human tag used in log lines and returned in `info` (e.g. "decoder").
    mod
        Raw Relax IRModule from `from_onnx`. Preparation is applied inside.
    target
        Compile target (must declare `num-cores`; use dict form).
    work_dir
        Directory to hold JSONDatabase files + tuning logs. Created if
        missing; existing contents are reused (resume semantics).
    max_trials_global
        Total tuning trials across all tasks. 200 is roughly the minimum
        for a measurable decoder speedup on the nano model; 1000-2000
        for something approaching well-tuned.
    max_trials_per_task
        Cap per-task. `None` = no cap (task scheduler distributes globally).
    strategy
        MetaSchedule search strategy. `"evolutionary"` is the 0.25 default
        and works on CPU targets. `"replay-trace"` is faster but coarser.
    seed
        Determinism control for the search. Same seed + same input mod
        + same work_dir replays deterministically.
    cost_model
        MetaSchedule cost-model backend. `"xgb"` (default) needs the
        `xgboost` package; auto-falls-back to `"random"` when it's
        missing. `"random"` scores candidates uniformly — tuning still
        produces measurements, just less directed.

    Returns
    -------
    (db, info)
        `db` is the persisted JSONDatabase. `info` is a JSON-friendly
        dict with the effective budget, wall time, task count, and record
        count — safe to embed in `tune-info.json` sidecar.
    """
    work_dir = Path(work_dir)
    work_dir.mkdir(parents=True, exist_ok=True)

    effective_cost_model = _resolve_cost_model(cost_model)

    info: dict[str, Any] = {
        "label": label,
        "work_dir": str(work_dir),
        "max_trials_global": max_trials_global,
        "max_trials_per_task": max_trials_per_task,
        "strategy": strategy,
        "seed": seed,
        "cost_model_requested": cost_model,
        "cost_model": effective_cost_model,
        "target": str(target),
        "tasks_extracted": None,
        "tune_seconds": None,
        "records": None,
        "error": None,
    }

    prepared = prepare_for_tuning(mod, target)
    tasks = extract_tasks(prepared, target)
    info["tasks_extracted"] = len(tasks)
    print(f"[{label}] MetaSchedule extracted {len(tasks)} tasks")

    if not tasks:
        # Nothing to tune — return an empty DB so downstream compile_relax
        # falls back to DLight/default schedules (same as untuned path).
        db = JSONDatabase(work_dir=str(work_dir), allow_missing=True)
        info["records"] = 0
        info["tune_seconds"] = 0.0
        return db, info

    print(
        f"[{label}] tuning: max_trials_global={max_trials_global} "
        f"max_trials_per_task={max_trials_per_task} strategy={strategy}"
    )
    t0 = time.perf_counter()
    try:
        db = tune_relax(
            prepared,
            {},
            target,
            work_dir=str(work_dir),
            max_trials_global=max_trials_global,
            max_trials_per_task=max_trials_per_task,
            strategy=strategy,
            seed=seed,
            cost_model=effective_cost_model,
        )
    except Exception as e:  # noqa: BLE001
        info["tune_seconds"] = round(time.perf_counter() - t0, 3)
        info["error"] = f"tune_relax raised: {e!r}"
        raise
    info["tune_seconds"] = round(time.perf_counter() - t0, 3)
    info["records"] = len(db)
    print(
        f"[{label}] tune finished in {info['tune_seconds']:.1f}s; "
        f"{info['records']} records in DB"
    )
    return db, info


def compile_with_database(
    mod: IRModule,
    target: tvm.target.Target,
    db: JSONDatabase,
) -> "relax.VMExecutable":
    """Apply the tuned DB when compiling the (unprepared) Relax module.

    `compile_relax` re-runs the same preparation passes internally, so
    the caller passes the raw `from_onnx` output — not the prepared one
    `tune_module` created — otherwise passes run twice and the workload
    hashes stop matching.
    """
    return compile_relax(db, mod, target, params=None)


__all__ = [
    "prepare_for_tuning",
    "count_tasks",
    "tune_module",
    "compile_with_database",
]
