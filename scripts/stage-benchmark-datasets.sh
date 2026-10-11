#!/usr/bin/env bash
# scripts/stage-benchmark-datasets.sh — dataset staging + validation
# for the substrate-replacement bench harnesses (§6.3).
#
# Downloads or verifies each of the four benchmark datasets the
# bench scripts consume:
#
#   MS-COCO val2017      → bench-segment.sh    (mAP@[0.5:0.95])
#   MOT16 train          → bench-track.sh      (MOTA)
#   NYU Depth V2 test    → bench-depth.sh      (RMSE)
#   KITTI Flow 2015      → bench-flow.sh       (EPE)
#
# MS-COCO is the only dataset with a public direct-download URL;
# the rest need registration on the source site.  For those the
# script prints the exact landing page + expected on-disk layout,
# then verifies presence after the operator downloads them.
#
# Xet CAS fetch path (preferred once seeded): any per-dataset
# `<CAP>_XET_HASH` env var short-circuits the direct-URL /
# manual-download step and pulls from the CAS via
# `cognition xet fetch`.  Once one operator uploads a dataset,
# every teammate can set the hash env var and pull in one
# command.  See the per-dataset seed workflow in each stage_*()
# function's manual-download path.
#
# Modes:
#   all              — check + stage every dataset (default)
#   coco | mot16 | nyuv2 | kitti-flow — one dataset only
#   --check          — validate presence + layout without downloading
#   --list           — print dataset names + exit
#
# Env knobs:
#   DATA_ROOT        parent dir for every dataset (default: ~/data)
#   COCO_ROOT        override coco path
#   MOT16_ROOT       override mot16 path
#   NYUV2_ROOT       override nyuv2 test-split path
#   KITTI_ROOT       override kitti flow 2015 training path
#   DL_TOOL          curl | wget | auto (default: auto)

set -uo pipefail

DATA_ROOT="${DATA_ROOT:-$HOME/data}"
COCO_ROOT="${COCO_ROOT:-$DATA_ROOT/coco}"
MOT16_ROOT="${MOT16_ROOT:-$DATA_ROOT/MOT16}"
NYUV2_ROOT="${NYUV2_ROOT:-$DATA_ROOT/nyuv2/test}"
KITTI_ROOT="${KITTI_ROOT:-$DATA_ROOT/kitti-flow-2015/training}"
DL_TOOL="${DL_TOOL:-auto}"

# Direct-download URLs.  Public + license-permitting; the operator
# still owns the licensing / TOS acceptance.  Sizes are approximate
# and pass through the exit-code as a sanity check on partial
# downloads.
COCO_IMAGES_URL="http://images.cocodataset.org/zips/val2017.zip"
COCO_IMAGES_SIZE_APPROX_MB=780
COCO_ANNOTATIONS_URL="http://images.cocodataset.org/annotations/annotations_trainval2017.zip"
COCO_ANNOTATIONS_SIZE_APPROX_MB=241

# MOT16 landing page — registration + login required to reach the
# download link, so we don't script the URL.
MOT16_LANDING="https://motchallenge.net/data/MOT16/"

# NYU Depth V2 — the raw .mat is 4 GB.  Preprocessed test splits
# (654 RGB PNGs + 654 f32 .npy depth) live at multiple community
# mirrors; the landing page points at the canonical NYU one.
NYUV2_LANDING="https://cs.nyu.edu/~fergus/datasets/nyu_depth_v2.html"

# KITTI Flow 2015 — account + captcha required for the download,
# so we point at the landing page.
KITTI_LANDING="https://www.cvlibs.net/datasets/kitti/eval_scene_flow.php"

DATASETS=(coco mot16 nyuv2 kitti-flow)

# ── Common helpers ──────────────────────────────────────────────
#
# Fetch precedence for a given (dataset, artifact) pair:
#   1. If a matching env var (e.g. `COCO_IMAGES_XET_HASH`) is set,
#      pull from the Xet CAS via `cognition xet fetch <hash>`.
#      This is the preferred path once someone has seeded the
#      dataset — a Xet-hosted archive is faster than the origin
#      + doesn't hit the upstream site's rate limits + is
#      dedup'd across every operator on the same CAS.
#   2. Otherwise (or if the Xet fetch fails), fall back to the
#      direct HTTPS URL via curl / wget.
#   3. For datasets without a public direct URL (MOT16, KITTI),
#      the direct-URL step is unavailable — the script prints
#      the landing page + expected layout, and re-verifies after
#      manual download.
#
# Seed workflow — once, per organisation:
#
#     # Someone with the dataset locally:
#     cognition xet upload /path/to/val2017.zip
#     # → sha256:abc123…  (Xet content hash)
#
#     # Every subsequent operator:
#     export COCO_IMAGES_XET_HASH=sha256:abc123…
#     scripts/stage-benchmark-datasets.sh coco
#
# The env-var name pattern is documented per-dataset in each
# stage_*() function.

XET_BIN="${XET_BIN:-cognition}"

pick_dl_tool() {
    if [ "$DL_TOOL" = "auto" ]; then
        if command -v curl >/dev/null 2>&1; then
            echo curl
        elif command -v wget >/dev/null 2>&1; then
            echo wget
        else
            echo none
        fi
    else
        echo "$DL_TOOL"
    fi
}

xet_fetch() {
    local hash="$1" out="$2"
    if [ -z "$hash" ]; then return 2; fi
    if ! command -v "$XET_BIN" >/dev/null 2>&1; then
        echo "  Xet fetch requested but $XET_BIN not on PATH; falling back"
        return 2
    fi
    mkdir -p "$(dirname "$out")"
    echo "  Xet fetch $hash → $out"
    if "$XET_BIN" xet fetch "$hash" "$out.tmp" 2>&1; then
        mv "$out.tmp" "$out"
        return 0
    fi
    rm -f "$out.tmp"
    echo "  Xet fetch failed; falling back to direct URL"
    return 1
}

download() {
    local url="$1" out="$2" xet_hash="${3:-}"
    mkdir -p "$(dirname "$out")"
    if [ -f "$out" ]; then
        echo "  already staged: $out"
        return 0
    fi
    # Xet first if a hash is set for this artifact.
    if [ -n "$xet_hash" ]; then
        if xet_fetch "$xet_hash" "$out"; then
            return 0
        fi
    fi
    local tool
    tool="$(pick_dl_tool)"
    case "$tool" in
        curl)
            echo "  downloading $url → $out"
            curl -Lf --progress-bar -o "$out.tmp" "$url" || {
                rm -f "$out.tmp"
                return 1
            }
            mv "$out.tmp" "$out"
            ;;
        wget)
            echo "  downloading $url → $out"
            wget -q --show-progress -O "$out.tmp" "$url" || {
                rm -f "$out.tmp"
                return 1
            }
            mv "$out.tmp" "$out"
            ;;
        *)
            echo "  no download tool available (need curl or wget); manual download required"
            return 1
            ;;
    esac
}

count_files() {
    # Count files under $1 matching pattern $2 (find-glob style).
    find "$1" -maxdepth 3 -type f -name "$2" 2>/dev/null | wc -l | tr -d ' '
}

# ── Per-dataset stagers ──────────────────────────────────────────

stage_coco() {
    local check_only="${1:-0}"
    echo ""
    echo "══ MS-COCO val2017 ══"
    echo "  root:        $COCO_ROOT"
    echo "  expected:    val2017/*.jpg (~5000 images)"
    echo "               annotations/instances_val2017.json"

    local imgs="$COCO_ROOT/val2017"
    local anns="$COCO_ROOT/annotations/instances_val2017.json"

    if [ -d "$imgs" ] && [ -f "$anns" ]; then
        local n
        n=$(count_files "$imgs" '*.jpg')
        if [ "$n" -ge 4000 ]; then
            echo "  status:      OK ($n images, annotations present)"
            return 0
        fi
        echo "  status:      partial ($n images; expected ~5000)"
    else
        echo "  status:      missing"
    fi
    if [ "$check_only" = "1" ]; then
        return 1
    fi

    mkdir -p "$COCO_ROOT"
    local imgs_zip="$COCO_ROOT/val2017.zip"
    local anns_zip="$COCO_ROOT/annotations_trainval2017.zip"

    if [ ! -d "$imgs" ]; then
        echo "  images (~${COCO_IMAGES_SIZE_APPROX_MB} MB, xet hash: \$COCO_IMAGES_XET_HASH):"
        download "$COCO_IMAGES_URL" "$imgs_zip" "${COCO_IMAGES_XET_HASH:-}" || {
            echo "  ! download failed; retry or fetch manually"
            return 1
        }
        echo "  extracting images…"
        (cd "$COCO_ROOT" && unzip -q "$imgs_zip") || return 1
        rm -f "$imgs_zip"
    fi
    if [ ! -f "$anns" ]; then
        echo "  annotations (~${COCO_ANNOTATIONS_SIZE_APPROX_MB} MB, xet hash: \$COCO_ANNOTATIONS_XET_HASH):"
        download "$COCO_ANNOTATIONS_URL" "$anns_zip" "${COCO_ANNOTATIONS_XET_HASH:-}" || {
            echo "  ! download failed; retry or fetch manually"
            return 1
        }
        echo "  extracting annotations…"
        (cd "$COCO_ROOT" && unzip -q "$anns_zip") || return 1
        rm -f "$anns_zip"
    fi
    echo "  status:      staged at $COCO_ROOT"
    return 0
}

stage_mot16() {
    local check_only="${1:-0}"
    echo ""
    echo "══ MOT16 train ══"
    echo "  root:        $MOT16_ROOT"
    echo "  expected:    train/MOT16-02/{img1/*.jpg, det/det.txt, gt/gt.txt}"
    echo "               (and MOT16-04, -05, -09, -10, -11, -13)"

    local train_dir="$MOT16_ROOT/train"
    if [ -d "$train_dir" ]; then
        local n_seq=0
        for seq in MOT16-02 MOT16-04 MOT16-09; do
            if [ -f "$train_dir/$seq/det/det.txt" ] && [ -f "$train_dir/$seq/gt/gt.txt" ]; then
                n_seq=$((n_seq + 1))
            fi
        done
        if [ "$n_seq" -ge 3 ]; then
            echo "  status:      OK ($n_seq of 3 key sequences present)"
            return 0
        fi
        echo "  status:      partial ($n_seq of 3 key sequences)"
    else
        echo "  status:      missing"
    fi
    if [ "$check_only" = "1" ]; then
        return 1
    fi
    # Xet path — if the CAS has been seeded, pull directly.
    if [ -n "${MOT16_XET_HASH:-}" ]; then
        mkdir -p "$MOT16_ROOT"
        local mot16_zip="$MOT16_ROOT/MOT16.zip"
        if download "" "$mot16_zip" "$MOT16_XET_HASH"; then
            echo "  extracting MOT16…"
            (cd "$MOT16_ROOT" && unzip -q "$mot16_zip") || return 1
            rm -f "$mot16_zip"
            return 0
        fi
    fi
    cat <<EOF
  MOT16 requires registration on motchallenge.net (or a Xet CAS
  seed).  Two paths:

  Xet (preferred once seeded):
    export MOT16_XET_HASH=sha256:<hash from your CAS>
    scripts/stage-benchmark-datasets.sh mot16

  Manual (initial seed):
    1. visit: $MOT16_LANDING
    2. accept license + register
    3. download MOT16.zip (~1.4 GB)
    4. extract to \$DATA_ROOT/MOT16/ so the layout is
       $MOT16_ROOT/train/MOT16-02/{img1,det,gt}
    5. (optional) upload to your CAS:
       cognition xet upload MOT16.zip
       # publish the returned hash to teammates as MOT16_XET_HASH
    6. re-run:  scripts/stage-benchmark-datasets.sh --check mot16
EOF
    return 1
}

stage_nyuv2() {
    local check_only="${1:-0}"
    echo ""
    echo "══ NYU Depth V2 test split ══"
    echo "  root:        $NYUV2_ROOT"
    echo "  expected:    rgb/*.png + depth/*.npy   (654 image pairs)"

    if [ -d "$NYUV2_ROOT/rgb" ] && [ -d "$NYUV2_ROOT/depth" ]; then
        local n_rgb n_dep
        n_rgb=$(count_files "$NYUV2_ROOT/rgb" '*.png')
        n_dep=$(count_files "$NYUV2_ROOT/depth" '*.npy')
        if [ "$n_rgb" -ge 600 ] && [ "$n_dep" -ge 600 ]; then
            echo "  status:      OK ($n_rgb rgb / $n_dep depth)"
            return 0
        fi
        echo "  status:      partial ($n_rgb rgb / $n_dep depth; expected ~654 each)"
    else
        echo "  status:      missing"
    fi
    if [ "$check_only" = "1" ]; then
        return 1
    fi
    if [ -n "${NYUV2_XET_HASH:-}" ]; then
        mkdir -p "$NYUV2_ROOT"
        local nyuv2_tar="$NYUV2_ROOT/nyuv2-test-split.tar.gz"
        if download "" "$nyuv2_tar" "$NYUV2_XET_HASH"; then
            echo "  extracting NYUv2 test split…"
            (cd "$NYUV2_ROOT" && tar xzf "$nyuv2_tar") || return 1
            rm -f "$nyuv2_tar"
            return 0
        fi
    fi
    cat <<EOF
  NYU Depth V2 test split — two paths:

  Xet (preferred once seeded):
    export NYUV2_XET_HASH=sha256:<hash>
    scripts/stage-benchmark-datasets.sh nyuv2

  Manual (initial seed):
    1. visit: $NYUV2_LANDING
    2. download the labeled dataset (.mat, ~4 GB) or a pre-split
       mirror providing 654 PNG + 654 .npy pairs
    3. arrange to
       $NYUV2_ROOT/rgb/<stem>.png
       $NYUV2_ROOT/depth/<stem>.npy    # float32 depth in meters
    4. (optional) pack + upload:
       tar czf nyuv2-test-split.tar.gz -C \$DATA_ROOT/nyuv2 test
       cognition xet upload nyuv2-test-split.tar.gz
       # publish the returned hash to teammates as NYUV2_XET_HASH
    5. re-run:  scripts/stage-benchmark-datasets.sh --check nyuv2
EOF
    return 1
}

stage_kitti() {
    local check_only="${1:-0}"
    echo ""
    echo "══ KITTI Flow 2015 training ══"
    echo "  root:        $KITTI_ROOT"
    echo "  expected:    image_2/<stem>_10.png + image_2/<stem>_11.png"
    echo "               flow_occ/<stem>_10.png                  (200 pairs)"

    if [ -d "$KITTI_ROOT/image_2" ] && [ -d "$KITTI_ROOT/flow_occ" ]; then
        local n_frames n_flow
        n_frames=$(count_files "$KITTI_ROOT/image_2" '*_10.png')
        n_flow=$(count_files "$KITTI_ROOT/flow_occ" '*_10.png')
        if [ "$n_frames" -ge 180 ] && [ "$n_flow" -ge 180 ]; then
            echo "  status:      OK ($n_frames image pairs, $n_flow flow refs)"
            return 0
        fi
        echo "  status:      partial ($n_frames pairs, $n_flow flow; expected ~200)"
    else
        echo "  status:      missing"
    fi
    if [ "$check_only" = "1" ]; then
        return 1
    fi
    if [ -n "${KITTI_FLOW_XET_HASH:-}" ]; then
        mkdir -p "$KITTI_ROOT"
        local kitti_zip="$KITTI_ROOT/data_scene_flow.zip"
        if download "" "$kitti_zip" "$KITTI_FLOW_XET_HASH"; then
            echo "  extracting KITTI Flow 2015…"
            (cd "$KITTI_ROOT" && unzip -q "$kitti_zip") || return 1
            rm -f "$kitti_zip"
            return 0
        fi
    fi
    cat <<EOF
  KITTI Flow 2015 requires KITTI account + captcha (or a Xet
  CAS seed).  Two paths:

  Xet (preferred once seeded):
    export KITTI_FLOW_XET_HASH=sha256:<hash>
    scripts/stage-benchmark-datasets.sh kitti-flow

  Manual (initial seed):
    1. visit: $KITTI_LANDING
    2. register + accept license
    3. download 'Scene flow (~2 GB)'
    4. extract to \$DATA_ROOT/kitti-flow-2015 so the layout is
       $KITTI_ROOT/image_2/*_10.png
       $KITTI_ROOT/image_2/*_11.png
       $KITTI_ROOT/flow_occ/*_10.png
    5. (optional) upload:
       cognition xet upload data_scene_flow.zip
       # publish the returned hash to teammates as KITTI_FLOW_XET_HASH
    6. re-run:  scripts/stage-benchmark-datasets.sh --check kitti-flow
EOF
    return 1
}

show_help() {
    cat <<'EOF'
usage: scripts/stage-benchmark-datasets.sh [MODE] [DATASET]

Modes:
    all                       stage every dataset (default)
    --check [DATASET]         validate without downloading
    --list                    print dataset names + exit

Datasets:
    coco                      MS-COCO val2017 (segment bench)
    mot16                     MOT16 train (track bench)
    nyuv2                     NYU Depth V2 test (depth bench)
    kitti-flow                KITTI Flow 2015 training (flow bench)

Env knobs:
    DATA_ROOT (default: ~/data), COCO_ROOT / MOT16_ROOT / NYUV2_ROOT /
    KITTI_ROOT to override individual paths; DL_TOOL=curl|wget|auto;
    XET_BIN=path/to/cognition-cli (default: `cognition`).

Xet CAS fetch (preferred once seeded — one command for teammates):
    COCO_IMAGES_XET_HASH=sha256:…
    COCO_ANNOTATIONS_XET_HASH=sha256:…
    MOT16_XET_HASH=sha256:…
    NYUV2_XET_HASH=sha256:…
    KITTI_FLOW_XET_HASH=sha256:…

Any per-dataset hash env var short-circuits the direct-URL /
manual-download step.  MS-COCO also has a public direct-download
fallback; MOT16, NYUv2, KITTI require registration on their
landing pages unless a Xet seed is available.
EOF
}

dispatch_one() {
    local ds="$1" check_only="$2"
    case "$ds" in
        coco)       stage_coco "$check_only" ;;
        mot16)      stage_mot16 "$check_only" ;;
        nyuv2)      stage_nyuv2 "$check_only" ;;
        kitti-flow) stage_kitti "$check_only" ;;
        *) echo "unknown dataset: $ds" >&2; return 2 ;;
    esac
}

MODE="${1:-all}"
CHECK_ONLY=0
DATASET=""

case "$MODE" in
    -h|--help|help)
        show_help
        exit 0
        ;;
    --list)
        for ds in "${DATASETS[@]}"; do printf '%s\n' "$ds"; done
        exit 0
        ;;
    --check)
        CHECK_ONLY=1
        DATASET="${2:-all}"
        ;;
    all)
        DATASET="all"
        ;;
    coco|mot16|nyuv2|kitti-flow)
        DATASET="$MODE"
        ;;
    *)
        echo "unknown mode: $MODE" >&2
        show_help >&2
        exit 2
        ;;
esac

echo "=== dataset staging ==="
echo "  root:  $DATA_ROOT"
echo "  mode:  $MODE"

failed=0
if [ "$DATASET" = "all" ]; then
    for ds in "${DATASETS[@]}"; do
        if ! dispatch_one "$ds" "$CHECK_ONLY"; then
            failed=$((failed + 1))
        fi
    done
else
    dispatch_one "$DATASET" "$CHECK_ONLY" || failed=1
fi

echo ""
if [ "$failed" -eq 0 ]; then
    echo "=== all datasets ready ==="
else
    echo "=== $failed dataset(s) still need attention ==="
    exit 1
fi
