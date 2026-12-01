#!/usr/bin/env python3
# Parse one EML message on stdin and emit the canonical JSON shape
# the Rust side also produces. Run with `python3 -I` so site-packages
# planted next to this script cannot shadow stdlib.
import json
import sys
from email import policy
from email.parser import BytesParser


def part_body(part):
    ctype = part.get_content_type()
    if part.is_multipart():
        return {"kind": "multipart"}
    if ctype.startswith("text/"):
        try:
            payload = part.get_content()
        except Exception:
            payload = part.get_payload(decode=True)
            if isinstance(payload, bytes):
                payload = payload.decode("utf-8", errors="replace")
        if isinstance(payload, bytes):
            payload = payload.decode("utf-8", errors="replace")
        return {"kind": "text", "subtype": ctype.split("/", 1)[1], "body": str(payload).rstrip("\r\n")}
    payload = part.get_payload(decode=True) or b""
    import base64
    return {"kind": "binary", "subtype": ctype.split("/", 1)[1] if "/" in ctype else "", "b64": base64.b64encode(payload).decode("ascii")}


def walk(part):
    nodes = [(part_headers(part), part_body(part))]
    if part.is_multipart():
        for sub in part.iter_parts():
            nodes.extend(walk(sub))
    return nodes


def part_headers(part):
    out = []
    for name, value in part.items():
        out.append([name.lower(), str(value).strip()])
    return out


def main():
    raw = sys.stdin.buffer.read()
    if not raw:
        print(json.dumps({"error": "empty"}))
        return
    msg = BytesParser(policy=policy.default).parsebytes(raw)
    top_headers = part_headers(msg)
    parts = walk(msg)
    print(json.dumps({"headers": top_headers, "parts": parts}))


if __name__ == "__main__":
    main()
