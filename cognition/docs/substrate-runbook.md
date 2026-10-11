# Substrate replacement — operator runbook

**Purpose.** After the 2026-09-27 substrate replacement (see
`docs/cognition-capability-substrate-replacements-plan.md`),
every layer between the Cognition trait surface and
`host:onnx-runtime` is in-tree.  The last mile is
operator-side: fetching weights, staging datasets, composing
artifacts, and running benches to produce numbers.  This
runbook is the exact copy-paste sequence.

Run `scripts/substrate-check.sh` at any point to see current
state.

---

## 1. Fetch weights (Xet-backed)

Each substrate capability has a canonical bundle declared in
`benches/default-bundles.toml`.  All eight defaults are
permissively licensed (Apache-2.0 / MIT / BSD-3-Clause) —
YOLOv8's AGPL is routed around via RT-DETR (R50vd).

Per-family bundle-shape reference (weights layout, preproc
constants, output shape, copy-paste smoke):

- `docs/hf-templates/sam2.md` — SAM-2 (segment / track-sam2-video)
- `docs/hf-templates/depth-anything.md` — Depth-Anything / DPT / MiDaS
- `docs/hf-templates/raft.md` — RAFT / GMFlow / PWC-Net

```bash
# List the defaults + their SPDX tags.
scripts/lib/default-bundles.sh || true
bash -c '. scripts/lib/default-bundles.sh
for cap in $(default_bundles_list); do
    repo=$(default_bundle_repo "$cap")
    lic=$(default_bundle_license "$cap")
    printf "%-24s %-12s %s\n" "$cap" "$lic" "$repo"
done'

# Fetch each bundle via cognition-hf (Xet-backed).
# The plan → fetch flow needs a card directory with config.json.
# Verified live 2026-09-27 against `onnx-community/rtdetr_r50vd_coco_o365`.
for cap in segment segment-sam2 depth flow regression detect; do
    repo=$(bash -c ". scripts/lib/default-bundles.sh; default_bundle_repo $cap")
    if [ -n "$repo" ]; then
        card_dir="/tmp/hf-cards/$(echo "$repo" | tr / -)"
        mkdir -p "$card_dir"
        # Metadata (mandatory for `plan`).  Skip files that 404 —
        # not every repo carries preprocessor_config.json.
        for f in config.json preprocessor_config.json; do
            curl -sfLo "$card_dir/$f" \
                "https://huggingface.co/$repo/resolve/main/$f" || true
        done
        # Plan writes manifest.json in $card_dir; fetch --exec then
        # downloads the artefacts named by that manifest.
        cognition-hf plan "$card_dir" --repo "$repo"
        cognition-hf fetch "$card_dir" --exec
    fi
done
```

`cognition-hf plan` writes the plan JSON next to the card
directory's config.json; `cognition-hf fetch --exec` then
downloads each declared artifact (weights + tokenizer +
preprocessor + labels) through Xet's content-addressed store.
A gated HF repo requires `HF_TOKEN` in the environment first.

### Verify

```bash
scripts/substrate-check.sh weights
```

---

## 2. Stage benchmark datasets

Four datasets back the four bench harnesses:

| Bench     | Dataset          | License  | Direct URL?           |
|---|---|---|---|
| segment   | MS-COCO val2017  | CC-BY 4.0 | yes (public HTTPS) |
| track     | MOT16 train      | ODbL     | no (registration + TOS)     |
| depth     | NYU Depth V2     | mixed    | landing page (no direct)    |
| flow      | KITTI Flow 2015  | CC-BY-NC | account + captcha           |

MS-COCO downloads via `stage-benchmark-datasets.sh coco` directly.
For the other three, one operator's TOS acceptance unlocks the
whole team via a shared artifact mirror.

### On "Xet upload" — what actually happens

The bench script's `xet_fetch` path calls `cognition xet fetch
<hash>` — that resolves against HuggingFace's Xet CAS (the
content-addressed CDN behind HF Hub).  Reading from Xet by
content hash is a first-class public operation.

**Writing directly to Xet is not.** Xet is a fetch layer, not
a general upload service.  To seed the team on a dataset, the
operator pushes the archive to a **private HuggingFace repo**
(`hf upload <org>/<repo> <file>`), which stores through Xet
server-side.  Teammates then fetch by content hash — the
`xet_fetch` path in `scripts/stage-benchmark-datasets.sh`.

The earlier `cognition xet upload` phrasing in this doc was
aspirational — no such CLI subcommand exists.  The real
seeding recipe is:

```bash
# Once per dataset — the seeding operator (needs org write access
# on the private HF repo the team uses for gated datasets):
scripts/stage-benchmark-datasets.sh mot16   # follows manual steps, stages to $MOT16_ROOT
hf upload <private-hf-org>/cognition-benches MOT16.zip \
    --path-in-repo mot16/MOT16.zip \
    --repo-type dataset
# Then note the content hash the HF server records for that upload;
# `hf` will report it, or `cognition xet fetch --url <hf resolve URL>`
# can be used to discover it via the object's SHA-256.

# Everyone else — one env var + one command:
export MOT16_XET_HASH=sha256:<hash-from-seeder>
scripts/stage-benchmark-datasets.sh mot16
```

Same shape for NYUv2 (`NYUV2_XET_HASH`) and KITTI
(`KITTI_FLOW_XET_HASH`).  MS-COCO also accepts
`COCO_IMAGES_XET_HASH` / `COCO_ANNOTATIONS_XET_HASH` overrides
that beat the direct HTTPS path.

If the team hasn't standardised a private-HF-org for dataset
mirrors yet, that's an operator-level decision to make before
the seeding op is well-defined — an S3 bucket or internal
artifact store with a content-addressed access path works
just as well; `xet_fetch` just needs to end up with the
right bytes at `<out>` for a given hash.

### Verify

```bash
scripts/stage-benchmark-datasets.sh --check
```

---

## 3. Compose the substrate artifacts

Every default bundle staged → produce the composed wasm per
capability:

```bash
scripts/compose-substrate.sh all
```

This componentizes the semantic guest + each plug crate
(via `componentize_crate`), then runs `plan_compose_pair`
through wasmos-compose.  Outputs land at
`target/wasm32-wasip1/release/*.composed.wasm`:

```
segment.composed.wasm            SegFormer / Mask2Former default
segment.sam2.composed.wasm       SAM-2 prompt-driven
depth.composed.wasm              Depth-Anything / DPT / MiDaS
flow.composed.wasm               RAFT / GMFlow / PWC-Net
regression.composed.wasm         scalar-regression heads
track.bytetrack.composed.wasm    ByteTrack + detect
track.sam2-video.composed.wasm   SAM-2 mask-driven tracking
```

Individual capability builds run with `scripts/compose-substrate.sh
<capability>`.  Recipe list: `scripts/compose-substrate.sh --list`.

---

## 4. Run the benches

Everything staged → produce real mAP / MOTA / RMSE / EPE
numbers:

```bash
scripts/bench-segment.sh    # COCO val2017 slice → mAP@[0.5:0.95]
scripts/bench-depth.sh      # NYUv2 test split → RMSE (m)
scripts/bench-flow.sh       # KITTI Flow 2015 → EPE (px)

# Track has two modes — the MOT-challenge protocol shape
# (det.txt → ByteTrack, isolates tracker quality) is the
# default:
scripts/bench-track.sh                          # MOTA
# End-to-end (composed detect + track):
MODE=e2e scripts/bench-track.sh                 # MOTA including detector errors
```

Each bench SKIPS cleanly when its prerequisites aren't ready
and prints the exact next step.

---

## 5. Optional — SAM-2 memory-attention

The tracker state format (`cognition-tracking-runtime::snapshot`)
reserves `VARIANT_SAM2_MEMORY = 1` for a SAM-2 memory-attention
carrier that wraps a ByteTrack payload plus per-track image_embed
features.  Wiring this needs:

1. A SAM-2 ONNX export that decomposes `memory-encoder` +
   `memory-attention` as standalone graphs (Meta's public
   `facebook/sam2-*` export ships them as internal ops of the
   decoder; a peer fork or a custom export decouples them).
2. Update `track-sam2-video-component`'s `save_state()` to emit
   `VARIANT_SAM2_MEMORY = 1` bytes containing the plain
   ByteTrack payload followed by memory features.
3. Update `restore_state()` to parse the memory features back
   into the guest.

The current guest emits `VARIANT_BYTETRACK = 0` — a valid
subset that skips memory features.  When the graph pair is
available, this is additive; no WIT change needed.

---

## Reference

- Plan: `docs/cognition-capability-substrate-replacements-plan.md`
- Spec: `docs/spec/cognition-capability-api.md`
  (see §7.1 / §8.1 / §14.1 for the in-tree implementer tables)
- Default bundles: `benches/default-bundles.toml`
- Memory pointer: [[cognition-substrate-replacements-shipped]]
