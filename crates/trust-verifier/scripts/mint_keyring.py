#!/usr/bin/env python3
"""Mint a trust-verifier v0.3 keyring JSON.

The keyring is the trust root the verifier consults on every verify:
each entry names a `key_id`, its 32-byte Ed25519 public key, a validity
window (`valid_from`, `valid_until`), and a `status` ("active" or
"revoked"). Signatures reference an entry by `key_id`; the verifier
resolves the entry, checks status + validity window, then verifies
the Ed25519 signature against `entry.public_key`.

This script mints ONE entry at a time — the operator composes several
by invoking it repeatedly and merging into a single JSON, or by
editing the JSON directly. Rotation is: mint a new entry with a new
key_id, distribute the new key material to whoever holds the signing
seeds, and either flip the old entry's status to "revoked" or let its
`valid_until` pass. Revocation takes effect on the next `set_keyring`
call in the running verifier.

Output shape (one entry — merge into a keyring by hand or with a
tiny wrapper):

    {
      "key_id":      42,
      "public_key":  "<64-hex-chars>",
      "valid_from":  1723507200,
      "valid_until": 1755043200,
      "status":      "active"
    }

For a full keyring, wrap N such entries in { "keys": [ ... ] } — that
JSON shape is what the driver serializes to CBOR before calling
`set_keyring` on the verifier.

Usage:

    python3 mint_keyring.py \\
        --key-id 42 \\
        --seed-hex 0000...0001 \\
        --valid-for-days 30 \\
        --status active \\
        --out entry-42.json

    # Then compose entries into a keyring:
    #   jq -s '{ keys: . }' entry-42.json entry-43.json > keyring.json

Same seed produces the same public key — persist seeds in your
release infrastructure. Prints the public key hex to stderr so
operators can record it out-of-band for auditing.
"""

from __future__ import annotations
import argparse
import json
import sys
import time
from pathlib import Path

import nacl.signing


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--key-id", type=int, required=True,
                    help="u32 identifier for this keyring entry")
    ap.add_argument("--seed-hex", required=True,
                    help="32-byte Ed25519 seed as 64 hex chars")
    ap.add_argument("--out", type=Path, required=True,
                    help="output path for this entry")
    ap.add_argument("--valid-from", type=int, default=None,
                    help="Unix seconds; default = now")
    ap.add_argument("--valid-for-days", type=float, default=30.0,
                    help="valid_until = valid_from + this * 86400. Default 30 days.")
    ap.add_argument("--status", choices=["active", "revoked"], default="active",
                    help="entry status; default 'active'")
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

    valid_from = args.valid_from if args.valid_from is not None else int(time.time())
    valid_until = valid_from + int(args.valid_for_days * 86400)
    if valid_until <= valid_from:
        print(f"ERR: valid-for-days must be positive (valid_from={valid_from},"
              f" valid_until={valid_until})", file=sys.stderr)
        return 1

    entry = {
        "key_id":      args.key_id,
        "public_key":  public_key.hex(),
        "valid_from":  valid_from,
        "valid_until": valid_until,
        "status":      args.status,
    }
    args.out.write_text(json.dumps(entry, indent=2) + "\n")

    print(f"minted key_id={args.key_id}  status={args.status}"
          f"  window=[{valid_from},{valid_until})"
          f"  ({args.valid_for_days} days)", file=sys.stderr)
    print(f"public_key={public_key.hex()}", file=sys.stderr)
    print(f"wrote {args.out}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
