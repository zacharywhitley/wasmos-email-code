# Fixture inputs for cactus-wasm numerical correctness tests

Three fixture families, one per capability:

- `whistle/*.wav` + `whistle/*.ref.json` — short English + non-English
  audio clips with reference transcripts captured from Cactus's own
  Python CLI (`needle download whistle && needle transcribe …`).
- `needle-text/*.jsonl` — (system_prompt, tools_json, user_input,
  expected_response) tuples.
- `needle-vlm/*.jpg` + `needle-vlm/*.ref.txt` — small image + reference
  caption pairs.

**Not committed in the first-pass scaffold** — fixtures land alongside
W3.a kernel port completion so phase-2 tests actually have content to
compare against.  Capture steps once Cactus's Python CLI is set up:

```bash
# Whistle
cactus run Cactus-Compute/whistle --audio clip.wav --word-timestamps \
    > whistle/clip.ref.json

# Needle text + tools
cat prompt.jsonl | cactus run Cactus-Compute/needle3 --tools tools.json \
    > needle-text/case.jsonl

# Needle VLM
cactus run Cactus-Compute/needle3 --image photo.jpg --prompt "Describe briefly." \
    > needle-vlm/photo.ref.txt
```

Target thresholds:
- Whistle: CER < 1% against the Python reference.
- Needle text: top-5 token-id equivalence at each decode step.
- Needle VLM: BLEU-1 > 0.6 against the reference caption.
