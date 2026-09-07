#!/usr/bin/env python3
"""Ed25519-sign compose:dynlink provider .wasm digests (v0.4 wire).

Reads a JSON of {id: wasm_path} (same shape as the adapter's provider
manifest) and produces a signature manifest at the given output path.

Two signing modes:

- **Direct** (v0.3-compatible): --key-id N, --seed-hex SEED. The seed
  MUST match a keyring entry whose key_id is N. Signatures verify
  directly under that keyring entry's public key.

- **Delegated** (v0.4): --key-id N (chain root — a keyring entry),
  --cert-chain cert1.json[,cert2.json,...] listing the cert chain
  from the operator root down to the LEAF signing key, --seed-hex
  SEED for the LEAF's key. Signatures verify only if every cert in
  the chain still verifies at check time AND the leaf signature
  verifies under the final cert's subject_public_key.

Signature manifest shape:

    {
        "<digest_hex>": {
            "key_id":      42,             // chain root (keyring entry)
            "cert_chain":  [ ... ],        // optional; v0.3 omits it
            "signature":   "<hex>",        // 64 bytes, detached, by LEAF
            "issued_at":   1723507200,
            "expires_at":  1723593600,
            "id":          "<optional label>"
        },
        ...
    }

The signature covers a fixed 52-byte message pre-image (unchanged from v0.3):

    digest (32) || issued_at.to_le_bytes(8) || expires_at.to_le_bytes(8)
                                            || key_id.to_le_bytes(4)

For delegated mode, the driver forwards `cert_chain` verbatim to the
verifier's endpoint#handle("verify", ...) and the verifier walks it.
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


def load_cert_chain(spec: str | None) -> list[dict]:
    """Parse --cert-chain PATH1[,PATH2,...] into a list of cert dicts
    stripped down to the four fields the verifier expects on the wire.
    Order matters: the operator root is index 0, the LEAF's issuer is
    the last cert. Emits [] when spec is None (direct-signing mode)."""
    if spec is None:
        return []
    chain = []
    for p in spec.split(","):
        p = p.strip()
        if not p:
            continue
        raw = json.loads(Path(p).read_text())
        # Only the wire fields — drop 'issuer_public_key' (informational).
        for k in ("subject_public_key", "valid_from", "valid_until", "cert_signature"):
            if k not in raw:
                raise SystemExit(f"cert {p}: missing field {k!r}")
        chain.append({
            "subject_public_key": raw["subject_public_key"],
            "valid_from":         raw["valid_from"],
            "valid_until":        raw["valid_until"],
            "cert_signature":     raw["cert_signature"],
        })
    return chain


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--providers", type=Path, required=True,
                    help="providers manifest to sign entries of ({id: wasm_path})")
    ap.add_argument("--key-id", type=int, required=True,
                    help="u32 keyring entry id (chain root, or direct signer if no --cert-chain)")
    ap.add_argument("--seed-hex", required=True,
                    help="32-byte Ed25519 seed as 64 hex chars for the LEAF signer; "
                         "direct mode: seed of the keyring entry; delegated: seed of "
                         "the key whose pubkey the final cert's subject_public_key names")
    ap.add_argument("--cert-chain", default=None,
                    help="comma-separated cert JSON paths (from sign_cert.py) — "
                         "empty ⇒ direct signing (v0.3-compat)")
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
    signer_public_key = signer.verify_key.encode()

    cert_chain = load_cert_chain(args.cert_chain)
    if cert_chain:
        # Delegated mode — signer's pubkey MUST match the LEAF cert's subject.
        expected = bytes.fromhex(cert_chain[-1]["subject_public_key"])
        if expected != signer_public_key:
            print(f"ERR: --seed-hex derives pubkey {signer_public_key.hex()[:16]}... "
                  f"but the final cert's subject is {expected.hex()[:16]}...  — "
                  f"the leaf signer's key must match the leaf cert's subject",
                  file=sys.stderr)
            return 1

    issued_at = args.issued_at if args.issued_at is not None else int(time.time())
    expires_at = issued_at + int(args.valid_for_hours * 3600)
    if expires_at <= issued_at:
        print(f"ERR: valid-for-hours must be positive (issued_at={issued_at},"
              f" expires_at={expires_at})", file=sys.stderr)
        return 1

    mode = f"delegated ({len(cert_chain)}-cert chain)" if cert_chain else "direct"
    print(f"signing mode: {mode}  key_id={args.key_id}"
          f"  leaf pubkey={signer_public_key.hex()[:16]}...", file=sys.stderr)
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
        entry: dict = {
            "key_id":     args.key_id,
            "signature":  signature.hex(),
            "issued_at":  issued_at,
            "expires_at": expires_at,
            "id":         pid,
        }
        if cert_chain:
            entry["cert_chain"] = cert_chain
        manifest[digest.hex()] = entry
        print(f"signed: {pid}  digest={digest.hex()[:16]}...")

    args.out.write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"wrote {args.out} ({len(manifest)} entries)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
