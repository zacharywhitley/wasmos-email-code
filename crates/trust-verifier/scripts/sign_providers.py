#!/usr/bin/env python3
"""Ed25519-sign compose:dynlink provider .wasm digests.

Reads a JSON of {id: wasm_path} (same shape as dynlink-providers.json)
and produces a signature manifest at the given output path:

    {
        "<digest_hex>": {
            "public_key": "<hex>",
            "signature":  "<hex>",
            "id":         "<optional label for humans>"
        },
        ...
    }

Uses pynacl (libsodium). The signing seed is passed via --seed-hex
(64 hex chars = 32 bytes). Same seed produces the same public key —
callers who ship providers under a stable identity persist the seed
in their release infrastructure.

Usage:
    python3 sign_providers.py \\
        --providers m7-cognition-compose/driver/dynlink-providers.json \\
        --seed-hex 0000000000000000000000000000000000000000000000000000000000000001 \\
        --out m7-cognition-compose/driver/dynlink-signatures.json
"""
from __future__ import annotations
import argparse
import hashlib
import json
import sys
from pathlib import Path

import nacl.signing


def sha256_file(p: Path) -> bytes:
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.digest()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--providers", type=Path, required=True,
                    help="dynlink-providers.json to sign entries of")
    ap.add_argument("--seed-hex", required=True,
                    help="32-byte Ed25519 seed as 64 hex chars")
    ap.add_argument("--out", type=Path, required=True,
                    help="signatures manifest output path")
    ap.add_argument("--skip", action="append", default=[],
                    help="skip these ids (e.g. trust-verifier itself)")
    args = ap.parse_args()

    seed = bytes.fromhex(args.seed_hex)
    if len(seed) != 32:
        print(f"ERR: --seed-hex must decode to 32 bytes, got {len(seed)}", file=sys.stderr)
        return 1
    signer = nacl.signing.SigningKey(seed)
    public_key = signer.verify_key.encode()  # 32 bytes

    providers_json = json.loads(args.providers.read_text())
    providers_root = args.providers.parent.parent  # driver/ → m7-cognition-compose/
    manifest = {}
    for pid, rel_path in providers_json.items():
        if pid in args.skip:
            print(f"skip: {pid} (--skip)", file=sys.stderr)
            continue
        wasm_path = Path(rel_path)
        if not wasm_path.is_absolute():
            wasm_path = providers_root / wasm_path
        if not wasm_path.exists():
            print(f"skip: {pid} ({wasm_path} missing)", file=sys.stderr)
            continue
        digest = sha256_file(wasm_path)
        signed = signer.sign(digest)
        signature = signed.signature  # 64 bytes, detached
        manifest[digest.hex()] = {
            "public_key": public_key.hex(),
            "signature":  signature.hex(),
            "id":         pid,
        }
        print(f"signed: {pid}  digest={digest.hex()[:16]}...")

    args.out.write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"wrote {args.out} ({len(manifest)} entries)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
