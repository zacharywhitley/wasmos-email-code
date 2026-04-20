#!/usr/bin/env python3
"""Pack a snapshot directory into a single .bin bundle for fast browser loading.

Format: sequence of entries, each:
  path_len:    u32 LE
  path:        utf-8 bytes (path_len)
  data_len:    u32 LE
  data:        raw bytes (data_len)

Terminated by path_len=0.

Usage: python3 pack-snapshot.py <snapshot-dir> <output.bin>
"""
import os, sys, struct

def pack(snap_dir, output):
    entries = []
    for root, dirs, files in os.walk(snap_dir):
        for f in sorted(files):
            full = os.path.join(root, f)
            rel = os.path.relpath(full, snap_dir)
            data = open(full, 'rb').read()
            entries.append((rel, data))

    with open(output, 'wb') as out:
        for path, data in entries:
            path_bytes = path.encode('utf-8')
            out.write(struct.pack('<I', len(path_bytes)))
            out.write(path_bytes)
            out.write(struct.pack('<I', len(data)))
            out.write(data)
        out.write(struct.pack('<I', 0))  # terminator

    total = sum(len(d) for _, d in entries)
    print(f"Packed {len(entries)} files ({total} bytes) → {output} ({os.path.getsize(output)} bytes)")

if __name__ == '__main__':
    if len(sys.argv) != 3:
        print(f"Usage: {sys.argv[0]} <snapshot-dir> <output.bin>")
        sys.exit(1)
    pack(sys.argv[1], sys.argv[2])
