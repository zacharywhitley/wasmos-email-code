#!/usr/bin/env python3
"""Measure real-model drift between batched and single-question
calls on vllm-sr/Vela-2.0-0.3B via the official SystemOne
interface.

Uses the Python reference (`vela2_inference.py`) shipped alongside
the ONNX weights.  Loads once, runs each fixture in two modes:

  * single : three single-question SystemOne requests per fixture.
  * batched: one 3-question SystemOne request per fixture.

Computes per-cell L1 drift between the two modes, aggregates
P50 / P95 / max per qtype, and writes a JSON report that a Rust
integration test asserts against the HF release's tolerances.

Prerequisites (one-time, run before this script):

    bash crates/vela2-component/scripts/fetch_model.sh
    (cd ~/git/cognition-models/vela-2.0-0.3b && \
        hf download vllm-sr/Vela-2.0-0.3B vela2_inference.py \
        --local-dir .)

Usage:

    python3 scripts/measure-vela2-drift.py \
        --model-dir ~/git/cognition-models/vela-2.0-0.3b \
        --out crates/vela2-composed-host/drift-report.json \
        --backend onnx
"""
from __future__ import annotations

import argparse
import json
import pathlib
import sys


def pct(xs: list[float], q: float) -> float:
    if not xs:
        return 0.0
    s = sorted(xs)
    idx = round((len(s) - 1) * q)
    return float(s[idx])


FIXTURES = [
    "Hi, I'm Tom Baker (tom.baker@example.com). What is the maximum "
    "daily dose of paracetamol for an adult?",
    "The warehouse ran out of stock and my order has been delayed "
    "by two weeks already.",
    "What's the derivative of sin(x) with respect to x?",
    "I think I was double-charged on my last invoice; can you check?",
    "The password reset email never arrived; is my account locked?",
    "Please schedule a check-up for my grandmother next Tuesday.",
]

CHOICE_Q = {
    "type": "choice",
    "instructions": "Which subject area is this request about?",
    "criteria": {
        "health": "medicine, clinical practice, nutrition, ageing or sexual health",
        "math":   "arithmetic, algebra, geometry, statistics or other mathematics",
        "other":  "a subject that fits none of the listed areas",
    },
}
NOUL_Q = {
    "type": "noul",
    "instructions": "Does this request contain personal information?",
}
SCORE_Q = {
    "type": "score",
    "instructions": "How urgent is this request?",
    "criteria": ["Routine", "Needs prompt attention", "Critical"],
}


def answer_for(systemone_out: dict, qid: str) -> dict:
    answers = systemone_out["answers"]
    if isinstance(answers, dict):
        if qid in answers:
            return answers[qid]
    else:
        for a in answers:
            if a.get("id") == qid or a.get("qid") == qid:
                return a
    raise KeyError(f"no answer with id {qid!r} in {systemone_out!r}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model-dir", required=True)
    ap.add_argument("--out",       required=True)
    ap.add_argument("--backend", default="onnx", choices=["onnx", "torch"])
    args = ap.parse_args()

    model_dir = pathlib.Path(args.model_dir).expanduser()
    sys.path.insert(0, str(model_dir))
    from vela2_inference import Vela2  # type: ignore

    v = Vela2(
        str(model_dir), backend=args.backend,
        onnx_file="onnx/model_fp16.onnx",
    )

    choice_drifts: list[float] = []
    noul_drifts:   list[float] = []
    score_drifts:  list[float] = []

    for i, req in enumerate(FIXTURES):
        state = {"request": req}
        # Three single-question SystemOne calls.
        single_c = v.system_one(state, {"c": CHOICE_Q})
        single_n = v.system_one(state, {"n": NOUL_Q})
        single_s = v.system_one(state, {"s": SCORE_Q})
        # One batched call.
        batched = v.system_one(state, {"c": CHOICE_Q, "n": NOUL_Q, "s": SCORE_Q})

        c_s = answer_for(single_c, "c").get("probabilities", {})
        c_b = answer_for(batched,  "c").get("probabilities", {})
        for k in c_s:
            choice_drifts.append(abs(c_b.get(k, 0.0) - c_s.get(k, 0.0)))

        n_s = answer_for(single_n, "n").get("noul", 0.0)
        n_b = answer_for(batched,  "n").get("noul", 0.0)
        noul_drifts.append(abs(n_b - n_s))

        s_s = answer_for(single_s, "s").get("probabilities", {})
        s_b = answer_for(batched,  "s").get("probabilities", {})
        for k in s_s:
            score_drifts.append(abs(s_b.get(k, 0.0) - s_s.get(k, 0.0)))

        print(f"[fx {i+1}/{len(FIXTURES)}] single+batched complete")

    report = {
        "schema":   "vela2-drift-report@v1",
        "model":    "vllm-sr/Vela-2.0-0.3B",
        "backend":  args.backend,
        "fixtures": len(FIXTURES),
        "choice":   {"p50": pct(choice_drifts, 0.5),
                     "p95": pct(choice_drifts, 0.95),
                     "max": max(choice_drifts) if choice_drifts else 0.0,
                     "cells": len(choice_drifts)},
        "noul":     {"p50": pct(noul_drifts, 0.5),
                     "p95": pct(noul_drifts, 0.95),
                     "max": max(noul_drifts) if noul_drifts else 0.0,
                     "cells": len(noul_drifts)},
        "score":    {"p50": pct(score_drifts, 0.5),
                     "p95": pct(score_drifts, 0.95),
                     "max": max(score_drifts) if score_drifts else 0.0,
                     "cells": len(score_drifts)},
    }
    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(f"\nwrote {out}")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
