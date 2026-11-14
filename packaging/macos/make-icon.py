#!/usr/bin/env python3
"""Draw the app icon (two lenses on a dark rounded square) as a 1024x1024 PNG, no dependencies. Usage: make-icon.py out.png"""
import struct, sys, zlib

N = int(sys.argv[2]) if len(sys.argv) > 2 else 1024
K = N / 1024.0
def inside_round(x, y, r=None):
    r = int(180 * K) if r is None else r
    cx = min(max(x, r), N - 1 - r); cy = min(max(y, r), N - 1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r

rows = []
for y in range(N):
    row = bytearray([0])
    for x in range(N):
        if not inside_round(x, y):
            row += b"\x00\x00\x00\x00"; continue
        px = (18, 22, 34, 255)
        for cx in (330 * K, 694 * K):
            d2 = (x - cx) ** 2 + (y - 520 * K) ** 2
            if d2 <= (190 * K) ** 2:
                px = (90, 200, 235, 255) if d2 >= (150 * K) ** 2 else (30, 60, 90, 255)
        if 480 * K <= x <= 544 * K and 500 * K <= y <= 540 * K:   # bridge
            px = (90, 200, 235, 255)
        row += bytes(px)
    rows.append(bytes(row))
raw = b"".join(rows)
def chunk(t, d):
    c = struct.pack(">I", len(d)) + t + d
    return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
