#!/usr/bin/env python3
"""Ed25519-sign compose:dynlink provider .wasm digests (v0.3 wire).

Reads a JSON of {id: wasm_path} (same shape as the adapter's provider
manifest) and produces a signature manifest at the given output path.
Signatures reference a keyring entry by `key_id`; `public_key` is NO
LONGER inline in each entry — the verifier resolves it via the
installed keyring:

    {
        "<digest_hex>": {
            "key_id":      42,             // u32, matches keyring entry
            "signature":   "<hex>",        // 64 bytes, detached
            "issued_at":   1723507200,     // Unix seconds
            "expires_at":  1723593600,
            "id":          "<optional label for humans>"
        },
        ...
    }

The signature covers a fixed 52-byte pre-image:

    digest (32) || issued_at.to_le_bytes(8) || expires_at.to_le_bytes(8)
                                            || key_id.to_le_bytes(4)

Any signer targeting trust-verifier v0.3 must produce this layout
byte-for-byte or the verifier will reject with an opaque
AuthenticationFailed.

Uses pynacl (libsodium). The signing seed passed via `--seed-hex` MUST
match the seed that produced `public_key` for `--key-id` in the
verifier's keyring — the verifier resolves entry by key_id and
verifies with that entry's public_key. Same seed produces the same
public key.

Usage:
    python3 sign_providers.py \\
        --providers <adapter-providers-manifest>.json \\
        --key-id 42 \\
        --seed-hex 0000...0001 \\
        --valid-for-hours 24 \\
        --skip trust-verifier \\
        --out <signatures-manifest>.json
"""
from __future__ import annotations
import argparse
import hashlib
import json
import struct
import sys
import time
from pathlib import Path

import nacl.signing


def sha256_file(p: Path) -> bytes:
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.digest()


def make_preimage(digest: bytes, issued_at: int, expires_at: int, key_id: int) -> bytes:
    """digest || issued_at LE u64 || expires_at LE u64 || key_id LE u32 — 52 bytes total."""
    return digest + struct.pack("<QQI", issued_at, expires_at, key_id)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--providers", type=Path, required=True,
                    help="providers manifest to sign entries of ({id: wasm_path})")
    ap.add_argument("--key-id", type=int, required=True,
                    help="u32 keyring entry id these signatures verify under")
    ap.add_argument("--seed-hex", required=True,
                    help="32-byte Ed25519 seed as 64 hex chars (must match keyring entry)")
    ap.add_argument("--out", type=Path, required=True,
                    help="signatures manifest output path")
    ap.add_argument("--skip", action="append", default=[],
                    help="skip these ids (e.g. trust-verifier itself)")
    ap.add_argument("--issued-at", type=int, default=None,
                    help="Unix seconds; default = now")
    ap.add_argument("--valid-for-hours", type=float, default=24.0,
                    help="expires_at = issued_at + this * 3600. Default 24h.")
    args = ap.parse_args()

    if not 0 <= args.key_id <= 0xFFFF_FFFF:
        print(f"ERR: --key-id must fit in u32 (got {args.key_id})", file=sys.stderr)
        return 1

    seed = bytes.fromhex(args.seed_hex)
    if len(seed) != 32:
        print(f"ERR: --seed-hex must decode to 32 bytes, got {len(seed)}", file=sys.stderr)
        return 1
    signer = nacl.signing.SigningKey(seed)
    public_key = signer.verify_key.encode()

    issued_at = args.issued_at if args.issued_at is not None else int(time.time())
    expires_at = issued_at + int(args.valid_for_hours * 3600)
    if expires_at <= issued_at:
        print(f"ERR: valid-for-hours must be positive (issued_at={issued_at},"
              f" expires_at={expires_at})", file=sys.stderr)
        return 1

    print(f"signing under key_id={args.key_id}  (pubkey={public_key.hex()[:16]}...)",
          file=sys.stderr)
    print(f"window: [{issued_at}, {expires_at})  = {args.valid_for_hours} h",
          file=sys.stderr)

    providers_json = json.loads(args.providers.read_text())
    providers_root = args.providers.parent.parent  # driver/ → project-root/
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
        pre_image = make_preimage(digest, issued_at, expires_at, args.key_id)
        signed = signer.sign(pre_image)
        signature = signed.signature
        manifest[digest.hex()] = {
            "key_id":     args.key_id,
            "signature":  signature.hex(),
            "issued_at":  issued_at,
            "expires_at": expires_at,
            "id":         pid,
        }
        print(f"signed: {pid}  digest={digest.hex()[:16]}...")

    args.out.write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"wrote {args.out} ({len(manifest)} entries)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
