#!/usr/bin/env python3
"""Issue a trust-verifier v0.4 delegation cert.

A cert delegates trust from an ISSUER key to a SUBJECT key for a
validity window. The verifier walks a chain of these, hop by hop,
starting from a keyring entry's public_key as the initial ISSUER,
until it reaches the LEAF key that signed the actual message.

Cert pre-image (80 bytes) — signed by the ISSUER:

    subject_public_key (32)
        || valid_from.to_le_bytes(8)
        || valid_until.to_le_bytes(8)
        || issuer_public_key (32)

The issuer pubkey is bound into the pre-image so a cert can't be
rewrapped under a different issuer.

Output (JSON):

    {
      "subject_public_key": "<64 hex chars>",
      "valid_from": 1723507200,
      "valid_until": 1755043200,
      "cert_signature": "<128 hex chars>",
      "issuer_public_key": "<64 hex chars>"    // for humans; not on wire
    }

`sign_providers.py --cert-chain cert1.json,cert2.json,...` picks up
these files and threads them into each signature manifest entry.

Usage:

    # Operator root at seed A delegates to producer key derived from
    # seed B for 90 days:
    python3 sign_cert.py \\
        --issuer-seed-hex 0000...0001 \\
        --subject-seed-hex 0000...0002 \\
        --valid-for-days 90 \\
        --out producer-cert.json

    # Or with a raw subject pubkey (e.g. producer only ever shared it,
    # not the seed):
    python3 sign_cert.py \\
        --issuer-seed-hex 0000...0001 \\
        --subject-public-key-hex 4cb5abf6ad79...ba29 \\
        --valid-for-days 90 \\
        --out producer-cert.json
"""

from __future__ import annotations
import argparse
import json
import struct
import sys
import time
from pathlib import Path

import nacl.signing


def make_cert_preimage(
    subject_public_key: bytes,
    valid_from: int,
    valid_until: int,
    issuer_public_key: bytes,
) -> bytes:
    """80 bytes: subject || valid_from LE || valid_until LE || issuer."""
    assert len(subject_public_key) == 32
    assert len(issuer_public_key) == 32
    return (
        subject_public_key
        + struct.pack("<QQ", valid_from, valid_until)
        + issuer_public_key
    )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--issuer-seed-hex", required=True,
                    help="32-byte Ed25519 seed for the ISSUER (64 hex chars)")
    sub = ap.add_mutually_exclusive_group(required=True)
    sub.add_argument("--subject-seed-hex",
                     help="Subject's 32-byte Ed25519 seed (64 hex chars). "
                          "Derives the subject pubkey; useful when the same "
                          "operator holds both seeds during dev/testing.")
    sub.add_argument("--subject-public-key-hex",
                     help="Subject's 32-byte Ed25519 public key (64 hex chars). "
                          "For prod: the subject holds their own seed and only "
                          "hands you the pubkey to sign a cert over.")
    ap.add_argument("--out", type=Path, required=True,
                    help="output path for the cert JSON")
    ap.add_argument("--valid-from", type=int, default=None,
                    help="Unix seconds; default = now")
    ap.add_argument("--valid-for-days", type=float, default=90.0,
                    help="valid_until = valid_from + this * 86400. Default 90 days.")
    args = ap.parse_args()

    issuer_seed = bytes.fromhex(args.issuer_seed_hex)
    if len(issuer_seed) != 32:
        print(f"ERR: --issuer-seed-hex must decode to 32 bytes, got {len(issuer_seed)}",
              file=sys.stderr)
        return 1
    issuer = nacl.signing.SigningKey(issuer_seed)
    issuer_public_key = issuer.verify_key.encode()

    if args.subject_seed_hex is not None:
        seed = bytes.fromhex(args.subject_seed_hex)
        if len(seed) != 32:
            print(f"ERR: --subject-seed-hex must decode to 32 bytes, got {len(seed)}",
                  file=sys.stderr)
            return 1
        subject_public_key = nacl.signing.SigningKey(seed).verify_key.encode()
    else:
        subject_public_key = bytes.fromhex(args.subject_public_key_hex)
        if len(subject_public_key) != 32:
            print(f"ERR: --subject-public-key-hex must decode to 32 bytes, "
                  f"got {len(subject_public_key)}", file=sys.stderr)
            return 1

    valid_from = args.valid_from if args.valid_from is not None else int(time.time())
    valid_until = valid_from + int(args.valid_for_days * 86400)
    if valid_until <= valid_from:
        print(f"ERR: valid-for-days must be positive (valid_from={valid_from},"
              f" valid_until={valid_until})", file=sys.stderr)
        return 1

    pre_image = make_cert_preimage(subject_public_key, valid_from, valid_until, issuer_public_key)
    cert_signature = issuer.sign(pre_image).signature  # 64 bytes detached

    cert = {
        "subject_public_key": subject_public_key.hex(),
        "valid_from":         valid_from,
        "valid_until":        valid_until,
        "cert_signature":     cert_signature.hex(),
        "issuer_public_key":  issuer_public_key.hex(),
    }
    args.out.write_text(json.dumps(cert, indent=2) + "\n")

    print(f"issued cert  issuer={issuer_public_key.hex()[:16]}..."
          f"  subject={subject_public_key.hex()[:16]}..."
          f"  window=[{valid_from},{valid_until})"
          f"  ({args.valid_for_days} days)", file=sys.stderr)
    print(f"wrote {args.out}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
