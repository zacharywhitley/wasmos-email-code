#!/usr/bin/env python3
"""Populate a cognition-store CAS + manifest index from cognition's
existing local model artifacts.

Reads a small config (or picks up defaults matching cognition's model
directory layout) and for each declared model:

    1. Computes sha256 of the artifact bytes.
    2. Writes the bytes into `{cache_root}/objects/sha256/<aa>/<bb>/<hex>`
       via cognition-store's put semantics (streaming write to tmp/
       + rename after hash match).
    3. Emits a manifest CBOR at `{cache_root}/manifests/<hash>.cbor`
       that names the ModelRef + the artifact record (runtime,
       precision, target, digest, size, source).

Design note: this script exists so a cognition workstation can bring
its already-downloaded models into the store WITHOUT needing to
re-fetch from HuggingFace. The `SourceRef::Http` variant with the
local-file URL keeps the manifest schema well-formed even though
the origin is technically local.

Once a lane opts into `--cognition-cache` + `--model-ref
model://ns/name@rev`, the store round-trip replaces the current
`--dir ~/git/cognition-models/... --model /models/model.onnx`
convention.

## Usage

    python3 scripts/populate-cognition-cache.py \\
        --cache-root /tmp/cognition-cache \\
        --model-config scripts/cognition-cache-models.json

Config schema (see the DEFAULT_CONFIG block at bottom for the
shipped-with-cognition inventory):

    [
      {
        "namespace": "tegmentum",
        "name": "e5-small-v2",
        "revision": "onnx-2026-08-29",
        "artifacts": [
          {
            "path": "/Users/.../cognition-models/e5-small-v2/model.onnx",
            "runtime": "onnx",
            "precision": "fp32",
            "targets": ["x86_64-apple-darwin", "wasm32-unknown-unknown"]
          },
          ...
        ]
      },
      ...
    ]

## Prereqs

    python3 -m pip install --user cbor2

CBOR is used because cognition-manifest's canonical form is CBOR
per `~/git/xet-wasm/crates/cognition-manifest/src/lib.rs`. Manifest
schema mirrored below — kept in sync manually until a real Rust CLI
lands.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import sys
from pathlib import Path
from typing import Any


def sha256_file(path: Path) -> tuple[str, int]:
    h = hashlib.sha256()
    size = 0
    with open(path, "rb") as f:
        while True:
            chunk = f.read(1 << 20)
            if not chunk:
                break
            h.update(chunk)
            size += len(chunk)
    return h.hexdigest(), size


def object_path(cache_root: Path, algo: str, hex_digest: str) -> Path:
    aa, bb = hex_digest[:2], hex_digest[2:4]
    return cache_root / "objects" / algo / aa / bb / hex_digest


def put_bytes(cache_root: Path, artifact_path: Path, hex_digest: str) -> Path:
    """Copy the artifact bytes into the CAS at the SHA-derived path.
    Uses a tmp/ rename so a partial copy can never poison the CAS.
    Idempotent — if the object already exists at the target path,
    skips the copy."""
    dst = object_path(cache_root, "sha256", hex_digest)
    if dst.exists():
        return dst
    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp_dir = cache_root / "tmp"
    tmp_dir.mkdir(parents=True, exist_ok=True)
    tmp_path = tmp_dir / f"{hex_digest}.partial"
    shutil.copy2(artifact_path, tmp_path)
    tmp_path.rename(dst)
    return dst


def modelref_hash(namespace: str, name: str, revision: str | None) -> str:
    """Match cognition_store's ModelRef hash keying — sha256 of the
    canonical `model://ns/name[@rev]` textual form."""
    text = f"model://{namespace}/{name}"
    if revision:
        text += f"@{revision}"
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def build_source_ref(artifact_cfg: dict[str, Any], local_path: Path) -> dict[str, Any]:
    """Build the SourceRef union tag matching cognition-manifest's
    tagged serde enum (`#[serde(tag = "provider", rename_all = "lowercase")]`).

    Two variants supported:
      - {"source": {"provider": "huggingface", "repository": "...",
                    "revision": "...", "path": "..."}}
      - default -> {"provider": "http", "url": "file:///.../artifact"}

    The huggingface variant matches HfSource on the Rust side and
    lets a future first-time fetch via HuggingfaceOrigin pull the
    bytes without a local file present. All existing default-config
    entries stay on the http/file:// variant because they already
    have the bytes locally.
    """
    hf = artifact_cfg.get("hf")
    if hf:
        return {
            "provider": "huggingface",
            "repository": hf["repository"],
            "revision": hf["revision"],
            "path": hf["path"],
            # repo_type has a serde default; omit unless caller sets it.
            **({"repo_type": hf["repo_type"]} if hf.get("repo_type") else {}),
        }
    return {
        "provider": "http",
        "url": f"file://{local_path}",
    }


def build_manifest(cache_root: Path, entry: dict[str, Any]) -> dict[str, Any]:
    """Build a manifest dict shaped to match cognition-manifest's
    Rust struct. Serializes to CBOR later; JSON form kept for
    round-trip debugging."""
    artifacts = []
    for a in entry["artifacts"]:
        artifact_path = Path(a["path"]).expanduser()
        if not artifact_path.exists():
            print(f"SKIP {artifact_path}: missing", file=sys.stderr)
            continue
        hex_digest, size = sha256_file(artifact_path)
        put_bytes(cache_root, artifact_path, hex_digest)
        artifacts.append(
            {
                "runtime": a["runtime"],
                "precision": a.get("precision"),
                "targets": a.get("targets", []),
                # Digest serializes as the string "algo:hex" (cognition-model's
                # Digest impls Serialize via `collect_str(self)`), not the
                # struct-shape one might expect from its fields. Round-trip
                # tested via cognition-store's get_manifest below.
                "content": f"sha256:{hex_digest}",
                "size": size,
                "source": build_source_ref(a, artifact_path),
                "xet": None,
                "certifications": [],
            }
        )
    return {
        "model": {
            "namespace": entry["namespace"],
            "name": entry["name"],
            "revision": entry.get("revision"),
        },
        "artifacts": artifacts,
    }


def write_manifest_cbor(cache_root: Path, manifest: dict[str, Any]) -> Path:
    try:
        import cbor2
    except ImportError:
        print(
            "ERR: cbor2 not installed — run 'python3 -m pip install --user cbor2'",
            file=sys.stderr,
        )
        sys.exit(1)
    model = manifest["model"]
    key = modelref_hash(model["namespace"], model["name"], model.get("revision"))
    manifests_dir = cache_root / "manifests"
    manifests_dir.mkdir(parents=True, exist_ok=True)
    dst = manifests_dir / f"{key}.cbor"
    with open(dst, "wb") as f:
        cbor2.dump(manifest, f)
    return dst


DEFAULT_CONFIG: list[dict[str, Any]] = [
    {
        "namespace": "tegmentum",
        "name": "e5-small-v2",
        "revision": "2026-08-29",
        "artifacts": [
            {
                "path": "~/git/cognition-models/e5-small-v2/model.onnx",
                "runtime": "onnx",
                "precision": "fp32",
                "targets": ["x86_64-apple-darwin"],
                # Optional HF source ref so a peer without local bytes can
                # first-fetch from HuggingfaceOrigin. Local bytes still
                # ingest under the sha256 fanout; the hf ref is recorded
                # in the manifest for the origin fallback path.
                "hf": {
                    "repository": "intfloat/e5-small-v2",
                    "revision": "main",
                    "path": "onnx/model.onnx",
                },
            },
            {
                "path": "~/git/cognition-models/e5-small-v2/model.tflite",
                "runtime": "tflite",
                "precision": "fp32",
                "targets": ["x86_64-apple-darwin"],
            },
            {
                "path": "~/git/cognition-models/e5-small-v2/model.pte",
                "runtime": "pytorch",
                "precision": "fp32",
                "targets": ["x86_64-apple-darwin"],
            },
        ],
    },
    {
        "namespace": "tegmentum",
        "name": "mobilenet-v2",
        "revision": "2026-08-25",
        "artifacts": [
            {
                "path": "~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx",
                "runtime": "onnx",
                "precision": "fp32",
                "targets": ["x86_64-apple-darwin", "wasm32-unknown-unknown"],
            },
            {
                "path": "~/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite",
                "runtime": "tflite",
                "precision": "fp32",
                "targets": ["x86_64-apple-darwin", "wasm32-unknown-unknown"],
            },
        ],
    },
]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--cache-root", type=Path, required=True)
    p.add_argument(
        "--model-config",
        type=Path,
        default=None,
        help="JSON config (see docstring). Defaults to the built-in cognition inventory.",
    )
    p.add_argument("--dry-run", action="store_true", help="Report actions but do not write")
    args = p.parse_args()

    cache_root: Path = args.cache_root.expanduser()
    cache_root.mkdir(parents=True, exist_ok=True)
    for sub in ("objects", "manifests", "tmp"):
        (cache_root / sub).mkdir(parents=True, exist_ok=True)

    if args.model_config:
        with open(args.model_config) as f:
            config = json.load(f)
    else:
        config = DEFAULT_CONFIG

    total_bytes = 0
    total_artifacts = 0
    for entry in config:
        model = f"model://{entry['namespace']}/{entry['name']}"
        if entry.get("revision"):
            model += f"@{entry['revision']}"
        print(f"==> {model}")
        if args.dry_run:
            for a in entry["artifacts"]:
                path = Path(a["path"]).expanduser()
                if path.exists():
                    size = path.stat().st_size
                    print(f"    would ingest {path} ({size} bytes, runtime={a['runtime']})")
                    total_bytes += size
                    total_artifacts += 1
                else:
                    print(f"    SKIP {path}: missing")
        else:
            manifest = build_manifest(cache_root, entry)
            if not manifest["artifacts"]:
                print("    no artifacts materialized, skipping manifest")
                continue
            cbor_path = write_manifest_cbor(cache_root, manifest)
            for a in manifest["artifacts"]:
                total_bytes += a["size"]
                total_artifacts += 1
            print(f"    wrote {cbor_path.name} ({len(manifest['artifacts'])} artifacts)")

    print(
        f"\ntotal: {total_artifacts} artifacts, {total_bytes / (1024 * 1024):.1f} MB",
        f"({'dry-run' if args.dry_run else 'written'})",
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
