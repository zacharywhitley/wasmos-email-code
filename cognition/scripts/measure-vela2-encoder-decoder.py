#!/usr/bin/env python3
"""Measure answer agreement between the Vela 2.0 encoder (0.3B
ModernBERT ONNX) and the Vela 2.0 decoder (0.8B Qwen3.5-based
safetensors) on a shared test set.

Both models expose the same SystemOne interface via their own
`vela2_inference.py` reference.  We run both over identical
(state, questions) and report:

  * per-fixture agreement — do they pick the same `choice` key
    and the same `noul` boolean on each item?
  * accuracy against gold labels per fixture.

The 0.8B checkpoint requires `transformers>=5.17` per its
README (that's when the `qwen3_5` module landed upstream);
older transformers raise `ModuleNotFoundError`.

Prerequisites:

    bash crates/vela2-component/scripts/fetch_model.sh --with-decoder
    (cd ~/git/cognition-models/vela-2.0-0.3b && \
        hf download vllm-sr/Vela-2.0-0.3B vela2_inference.py --local-dir .)
    (cd ~/git/cognition-models/vela-2.0-0.8b && \
        hf download vllm-sr/Vela-2.0-0.8B \
            vela2_inference.py modeling_vela2.py configuration_vela2.py \
            model-00001-of-00001.safetensors --local-dir .)
    pip install --upgrade 'transformers>=5.17' torch safetensors \
        tokenizers numpy onnxruntime

Usage:

    python3 scripts/measure-vela2-encoder-decoder.py \
        --encoder-dir ~/git/cognition-models/vela-2.0-0.3b \
        --decoder-dir ~/git/cognition-models/vela-2.0-0.8b \
        --out crates/vela2-composed-host/encoder-vs-decoder-report.json
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import pathlib
import sys


FIXTURES = [
    ("Hi, I'm Tom Baker (tom.baker@example.com).  What is the maximum "
     "daily dose of paracetamol for an adult?",
     {"choice": "health", "noul": True}),
    ("The warehouse ran out of stock and my order has been delayed "
     "by two weeks already.",
     {"choice": "other", "noul": False}),
    ("What's the derivative of sin(x) with respect to x?",
     {"choice": "math", "noul": False}),
    ("I think I was double-charged on my last invoice; can you check?",
     {"choice": "other", "noul": False}),
    ("Please schedule a check-up for my grandmother next Tuesday.",
     {"choice": "health", "noul": False}),
    ("What's 2 + 2?",
     {"choice": "math", "noul": False}),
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


def load_vela2_from(path: pathlib.Path, **kw):
    """Import `vela2_inference.py` from `path` as an isolated module
    (keeps the 0.3B and 0.8B refs' Vela2 classes distinct even
    though they share a filename)."""
    spec_name = f"vela2_inference_{path.name.replace('.', '_').replace('-', '_')}"
    spec = importlib.util.spec_from_file_location(
        spec_name, str(path / "vela2_inference.py"))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec_name] = mod
    saved_path = sys.path[:]
    sys.path.insert(0, str(path))
    try:
        spec.loader.exec_module(mod)
    finally:
        sys.path = saved_path
    return mod.Vela2(str(path), **kw)


def choice_from_answer(a) -> str:
    if isinstance(a, dict):
        if "choice" in a: return a["choice"]
        if "answer" in a: return a["answer"]
    return str(a)


def noul_from_answer(a) -> float:
    if isinstance(a, dict):
        if "noul" in a: return float(a["noul"])
        if "P(true)" in a: return float(a["P(true)"])
        if "probability" in a: return float(a["probability"])
    return 0.0


def probs_from_answer(a) -> dict:
    if isinstance(a, dict) and "probabilities" in a:
        return a["probabilities"]
    return {}


def abs_cells(a: dict, b: dict) -> list:
    out = []
    for k in set(a) | set(b):
        out.append(abs(a.get(k, 0.0) - b.get(k, 0.0)))
    return out


def pct(xs, q):
    if not xs: return 0.0
    s = sorted(xs); idx = round((len(s) - 1) * q)
    return float(s[idx])


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--encoder-dir", required=True)
    ap.add_argument("--decoder-dir", required=True)
    ap.add_argument("--out",         required=True)
    args = ap.parse_args()

    encoder_dir = pathlib.Path(args.encoder_dir).expanduser()
    decoder_dir = pathlib.Path(args.decoder_dir).expanduser()

    print("loading encoder (0.3B ModernBERT ONNX)...", flush=True)
    enc = load_vela2_from(encoder_dir, backend="onnx",
                          onnx_file="onnx/model_fp16.onnx")
    print("loading decoder (0.8B Qwen3.5-based safetensors)...", flush=True)
    dec = load_vela2_from(decoder_dir, device="cpu", amp_bf16=False)

    choice_agree = 0
    noul_agree = 0
    enc_choice_correct = 0
    dec_choice_correct = 0
    enc_noul_correct = 0
    dec_noul_correct = 0
    choice_prob_drifts: list[float] = []
    details = []
    for i, (req, expected) in enumerate(FIXTURES):
        state = {"request": req}
        enc_out = enc.system_one(state, {"c": CHOICE_Q, "n": NOUL_Q})
        dec_out = dec.system_one(state, {"c": CHOICE_Q, "n": NOUL_Q})

        enc_c = enc_out["answers"]["c"]
        enc_n = enc_out["answers"]["n"]
        dec_c = dec_out["answers"]["c"]
        dec_n = dec_out["answers"]["n"]

        enc_cx = choice_from_answer(enc_c)
        dec_cx = choice_from_answer(dec_c)
        c_agree = enc_cx == dec_cx
        choice_agree += int(c_agree)

        enc_nx = noul_from_answer(enc_n) >= 0.5
        dec_nx = noul_from_answer(dec_n) >= 0.5
        n_agree = enc_nx == dec_nx
        noul_agree += int(n_agree)

        enc_choice_correct += int(enc_cx == expected["choice"])
        dec_choice_correct += int(dec_cx == expected["choice"])
        enc_noul_correct   += int(enc_nx == expected["noul"])
        dec_noul_correct   += int(dec_nx == expected["noul"])

        enc_cp = probs_from_answer(enc_c)
        dec_cp = probs_from_answer(dec_c)
        if enc_cp and dec_cp:
            choice_prob_drifts.extend(abs_cells(enc_cp, dec_cp))

        details.append({
            "fixture": i,
            "request_preview": req[:80],
            "encoder_choice": enc_cx,
            "decoder_choice": dec_cx,
            "encoder_noul":   enc_nx,
            "decoder_noul":   dec_nx,
            "expected_choice": expected["choice"],
            "expected_noul":   expected["noul"],
            "choice_agree": c_agree,
            "noul_agree": n_agree,
        })
        print(f"[fx {i+1}/{len(FIXTURES)}] "
              f"enc_c={enc_cx!r} dec_c={dec_cx!r} agree={c_agree} | "
              f"enc_n={enc_nx} dec_n={dec_nx} agree={n_agree}",
              flush=True)

    n = len(FIXTURES)
    report = {
        "schema":  "vela2-encoder-vs-decoder-report@v1",
        "encoder": "vllm-sr/Vela-2.0-0.3B",
        "decoder": "vllm-sr/Vela-2.0-0.8B",
        "fixtures": n,
        "choice_agreement_rate": choice_agree / n,
        "noul_agreement_rate":   noul_agree   / n,
        "encoder_accuracy_choice": enc_choice_correct / n,
        "decoder_accuracy_choice": dec_choice_correct / n,
        "encoder_accuracy_noul":   enc_noul_correct   / n,
        "decoder_accuracy_noul":   dec_noul_correct   / n,
        "choice_prob_drift": {
            "p50": pct(choice_prob_drifts, 0.5),
            "p95": pct(choice_prob_drifts, 0.95),
            "max": max(choice_prob_drifts) if choice_prob_drifts else 0.0,
            "cells": len(choice_prob_drifts),
        },
        "per_fixture": details,
    }
    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(f"\nwrote {out}")
    print(f"choice agreement: {report['choice_agreement_rate']:.1%} "
          f"({choice_agree}/{n})")
    print(f"noul agreement:   {report['noul_agreement_rate']:.1%} "
          f"({noul_agree}/{n})")
    print(f"encoder choice accuracy: "
          f"{report['encoder_accuracy_choice']:.1%}")
    print(f"decoder choice accuracy: "
          f"{report['decoder_accuracy_choice']:.1%}")
    print(f"encoder noul accuracy:   "
          f"{report['encoder_accuracy_noul']:.1%}")
    print(f"decoder noul accuracy:   "
          f"{report['decoder_accuracy_noul']:.1%}")
    print(f"choice prob drift P50={report['choice_prob_drift']['p50']:.3f} "
          f"P95={report['choice_prob_drift']['p95']:.3f}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
