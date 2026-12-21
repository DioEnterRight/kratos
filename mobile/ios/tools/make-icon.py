"""Writes a 1024x1024 app icon (dark, cyan particle ring) with the standard library only."""
import math, struct, sys, zlib

N = 1024
out = sys.argv[1]
rows = []
for y in range(N):
    row = bytearray([0])
    for x in range(N):
        dx, dy = (x - N / 2) / (N / 2), (y - N / 2) / (N / 2)
        r = math.hypot(dx, dy)
        glow = math.exp(-((r - 0.42) ** 2) / 0.012)
        core = math.exp(-(r ** 2) / 0.06) * 0.35
        k = min(1.0, glow + core)
        rr = int(6 + 56 * k)
        gg = int(8 + 217 * k)
        bb = int(12 + 243 * k)
        row += bytes((rr, gg, bb))
    rows.append(bytes(row))
raw = b"".join(rows)

def chunk(t, d):
    c = struct.pack(">I", len(d)) + t + d
    return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
open(out, "wb").write(png)
