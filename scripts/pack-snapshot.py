#!/usr/bin/env python3
"""Pack a snapshot directory into a single compressed .bin bundle.

Format v2 (compressed): magic "WMSN" + version u32 LE, then entries:
  path_len:     u32 LE
  path:         utf-8 bytes (path_len)
  raw_len:      u32 LE   (uncompressed size)
  compressed_len: u32 LE (compressed size; 0 = stored uncompressed)
  data:         bytes (compressed_len if >0, else raw_len)

Terminated by path_len=0.

Memory chunks (.bin files > 4KB) are gzip-compressed.
Small files (manifests, JSON) are stored uncompressed.

Usage: python3 pack-snapshot.py <snapshot-dir> <output.bin>
"""
import gzip, os, sys, struct

MAGIC = b'WMSN'
VERSION = 2
COMPRESS_THRESHOLD = 4096  # only compress files > 4KB

def pack(snap_dir, output):
    entries = []
    for root, dirs, files in os.walk(snap_dir):
        for f in sorted(files):
            full = os.path.join(root, f)
            rel = os.path.relpath(full, snap_dir)
            data = open(full, 'rb').read()
            entries.append((rel, data))

    raw_total = sum(len(d) for _, d in entries)
    compressed_total = 0

    with open(output, 'wb') as out:
        out.write(MAGIC)
        out.write(struct.pack('<I', VERSION))

        for path, data in entries:
            path_bytes = path.encode('utf-8')
            raw_len = len(data)

            # Compress large binary files
            if raw_len > COMPRESS_THRESHOLD and path.endswith('.bin'):
                compressed = gzip.compress(data, compresslevel=6)
                if len(compressed) < raw_len * 0.9:  # only use if >10% savings
                    out.write(struct.pack('<I', len(path_bytes)))
                    out.write(path_bytes)
                    out.write(struct.pack('<I', raw_len))
                    out.write(struct.pack('<I', len(compressed)))
                    out.write(compressed)
                    compressed_total += len(compressed)
                    continue

            # Store uncompressed
            out.write(struct.pack('<I', len(path_bytes)))
            out.write(path_bytes)
            out.write(struct.pack('<I', raw_len))
            out.write(struct.pack('<I', 0))  # 0 = not compressed
            out.write(data)
            compressed_total += raw_len

        out.write(struct.pack('<I', 0))  # terminator

    final_size = os.path.getsize(output)
    ratio = (1 - final_size / raw_total) * 100 if raw_total > 0 else 0
    print(f"Packed {len(entries)} files ({raw_total} bytes) → {output} ({final_size} bytes, {ratio:.0f}% smaller)")

if __name__ == '__main__':
    if len(sys.argv) != 3:
        print(f"Usage: {sys.argv[0]} <snapshot-dir> <output.bin>")
        sys.exit(1)
    pack(sys.argv[1], sys.argv[2])
