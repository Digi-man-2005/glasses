#!/usr/bin/env python3
"""Draw the app icon (two lenses on a dark rounded square) as a 1024x1024 PNG, no dependencies. Usage: make-icon.py out.png"""
import struct, sys, zlib

N = 1024
def inside_round(x, y, r=180):
    cx = min(max(x, r), N - 1 - r); cy = min(max(y, r), N - 1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r

rows = []
for y in range(N):
    row = bytearray([0])
    for x in range(N):
        if not inside_round(x, y):
            row += b"\x00\x00\x00\x00"; continue
        px = (18, 22, 34, 255)
        for cx in (330, 694):
            d2 = (x - cx) ** 2 + (y - 520) ** 2
            if d2 <= 190 ** 2:
                px = (90, 200, 235, 255) if d2 >= 150 ** 2 else (30, 60, 90, 255)
        if 480 <= x <= 544 and 500 <= y <= 540:   # bridge
            px = (90, 200, 235, 255)
        row += bytes(px)
    rows.append(bytes(row))
raw = b"".join(rows)
def chunk(t, d):
    c = struct.pack(">I", len(d)) + t + d
    return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
