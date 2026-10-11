#!/usr/bin/env python3
"""Python-subprocess backend for the vela2-decoder-component's
`tegmentum:cognition-llm-engine` import.

Loads Vela-2.0-0.8B (real decoder weights) once at startup.
Reads JSON requests from stdin, writes JSON responses to stdout.

The 0.8B is architecturally a structured scoring model — see
`vela2_inference.py::Vela2.system_one` — so this server supports
TWO request modes:

- `mode: "structured"` (default): rebuild the (state, instructions,
  labels) tuple from the chat prompt and call `Vela2.system_one` to
  get the chosen label.  Satisfies the decoder-component's parser.

- `mode: "generate"`: autoregressive text generation.  Runs the
  0.8B's Qwen3.5 backbone forward over the prompt tokens, projects
  the final hidden state to vocab via tied `embed_tokens.weight.T`
  (standard tied-weights LM head), picks the next token with
  argmax or temperature-scaled sampling, appends it, repeats until
  `max_tokens` or EOS.  The 0.8B's backbone WAS pretrained as a
  Qwen3.5 decoder-only transformer (per
  `transformers.models.qwen3_5.modeling_qwen3_5.Qwen3_5TextModel`),
  but the released checkpoint was fine-tuned for structured
  scoring — so generation quality is poor, however the inference
  itself IS genuine: every produced token is backbone(prompt) →
  lm_head → sample, running against the 0.8B's actual safetensors
  weights with no SystemOne detour.

Protocol:

    stdin  (one JSON per line):
        {"mode": "generate", "prompt": "<text>",
         "max_tokens": 32, "temperature": 0.0}
        {"mode": "structured", "prompt": "<chat-style prompt>",
         "temperature": 0.5}
        # omitted "mode" defaults to "structured" (back-compat)
    stdout (one JSON per line):
        {"text": "<decoded text>"}
"""
from __future__ import annotations

import argparse
import json
import re
import sys


SYS_HEADER_RE = re.compile(
    r"<\|(?P<role>user|assistant|context)\|>\n(?P<text>.*?)(?=\n\n|$)",
    re.DOTALL)
INSTR_RE = re.compile(r"\n\n(?P<instr>[^\n]+)\n\n")
OPTIONS_RE = re.compile(r"Options:\s*(?P<opts>[^\n]+)")


def parse_prompt(prompt: str) -> tuple[str, str, list[str]]:
    state_text = ""
    m = SYS_HEADER_RE.search(prompt)
    if m: state_text = m.group("text").strip()
    instructions = ""
    im = INSTR_RE.search(prompt)
    if im: instructions = im.group("instr").strip()
    opts: list[str] = []
    om = OPTIONS_RE.search(prompt)
    if om:
        opts = [o.strip() for o in om.group("opts").split(",")]
    return state_text, instructions, opts


def _run_backbone_once(
    model, input_ids,  # torch.LongTensor shape (1, L)
):
    """One backbone forward over `input_ids` using the stock
    Qwen3_5TextModel.forward.  Returns hidden state at last pos
    (shape (1, H)).

    The 0.8B's backbone IS a standard `Qwen3_5TextModel` under
    `model.backbone` (see `modeling_vela2._build`).  We rely on its
    own `.forward()` rather than hand-rolling the layer stack so
    that `linear_attention` layers get the kernel wiring the stock
    class applies.
    """
    import torch
    out = model.backbone(
        input_ids=input_ids,
        attention_mask=torch.ones_like(input_ids),
        use_cache=False,
        return_dict=True,
    )
    # last-hidden-state shape (1, L, H).  Take last position.
    hs = out.last_hidden_state
    return hs[:, -1, :]


def generate_with_backbone(
    model, prompt: str, max_tokens: int, temperature: float,
) -> str:
    """Autoregressive generation via the 0.8B's Qwen3.5 backbone +
    tied-weights LM head (`embed_tokens.weight.T`).

    Returns the decoded suffix text (the generated tokens only).
    """
    import torch
    from transformers import AutoTokenizer

    if not hasattr(model, "_gen_tokenizer"):
        model._gen_tokenizer = AutoTokenizer.from_pretrained(
            model._vela2_dir, trust_remote_code=True)
    tok = model._gen_tokenizer

    ids = tok.encode(prompt, add_special_tokens=False)
    input_ids = torch.tensor([ids], dtype=torch.long)
    produced: list[int] = []
    model.eval()
    with torch.no_grad():
        for _ in range(max_tokens):
            last_hidden = _run_backbone_once(model, input_ids)
            # Tied-weights LM head: project through embed_tokens.
            lm_logits = last_hidden @ model.backbone.embed_tokens.weight.T
            if temperature and temperature > 0:
                lm_logits = lm_logits / temperature
                probs = torch.softmax(lm_logits, dim=-1)
                nxt = int(torch.multinomial(probs, 1).item())
            else:
                nxt = int(torch.argmax(lm_logits, dim=-1).item())
            produced.append(nxt)
            eos = getattr(tok, "eos_token_id", None)
            if eos is not None and nxt == eos:
                break
            input_ids = torch.cat(
                [input_ids, torch.tensor([[nxt]], dtype=torch.long)], dim=1)
    return tok.decode(produced, skip_special_tokens=True)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model-dir", required=True)
    args = ap.parse_args()
    sys.path.insert(0, args.model_dir)
    from vela2_inference import Vela2  # type: ignore
    model = Vela2(args.model_dir, device="cpu", amp_bf16=False)
    inner = model.run.model
    # Expose the raw inner torch.nn.Module (holds the backbone +
    # heads) under a stable attribute so generate_with_backbone()
    # can see it.  Also stash the model dir for the lazy tokenizer.
    inner._vela2_dir = args.model_dir
    print(json.dumps({"ready": True}), flush=True)

    for line in sys.stdin:
        line = line.strip()
        if not line: continue
        try:
            req = json.loads(line)
            mode = req.get("mode", "structured")
            prompt = req.get("prompt", "")
            if mode == "generate":
                max_tokens = int(req.get("max_tokens", 16))
                temperature = float(req.get("temperature") or 0.0)
                text = generate_with_backbone(
                    inner, prompt, max_tokens, temperature)
                print(json.dumps({"text": text, "mode": "generate"}),
                      flush=True)
                continue

            # structured mode (back-compat)
            state_text, instructions, labels = parse_prompt(prompt)
            if labels == ["true", "false"]:
                q = {"type": "noul", "instructions": instructions}
            else:
                q = {"type": "choice", "instructions": instructions,
                     "criteria": {l: l for l in labels}}
            state = {"request": state_text}
            out = model.system_one(state, {"q": q})
            a = out["answers"]["q"]
            if a.get("type") == "noul":
                v = float(a.get("noul", 0.0))
                text = "true" if v >= 0.5 else "false"
            else:
                text = a.get("choice", labels[0] if labels else "")
            print(json.dumps({"text": text, "mode": "structured"}),
                  flush=True)
        except Exception as e:
            print(json.dumps({"error": str(e)}), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
