"""Writes the 1024x1024 app icon (the particle orb on near-black) with the standard library only.

usage: python make-icon.py OUT.png
"""
import math
import struct
import sys
import zlib

N = 1024
BG = (9, 9, 11)
ACCENT = (56, 217, 255)
HOT = (196, 244, 255)


def main(out):
    light = [0.0] * (N * N)
    c = N / 2
    radius = N * 0.325

    for y in range(N):
        for x in range(N):
            d = math.hypot(x - c, y - c) / (N / 2)
            light[y * N + x] = 0.20 * math.exp(-(d / 0.55) ** 2) + 0.34 * math.exp(-(d / 0.26) ** 2)

    def splat(px, py, r, strength):
        for y in range(max(0, int(py - r - 2)), min(N, int(py + r + 3))):
            for x in range(max(0, int(px - r - 2)), min(N, int(px + r + 3))):
                edge = r + 0.5 - math.hypot(x - px, y - py)
                if edge > 0:
                    light[y * N + x] += strength * min(1.0, edge)

    count = 620
    angle, tilt = 0.6, 0.35
    for i in range(count):
        y = 1 - 2 * (i + 0.5) / count
        ring = math.sqrt(1 - y * y)
        a = i * 2.399963229728653
        px, pz = math.cos(a) * ring, math.sin(a) * ring
        x = px * math.cos(angle) + pz * math.sin(angle)
        z0 = -px * math.sin(angle) + pz * math.cos(angle)
        yy = y * math.cos(tilt) - z0 * math.sin(tilt)
        z = y * math.sin(tilt) + z0 * math.cos(tilt)
        depth = (z + 1) / 2
        splat(c + x * radius, c + yy * radius, 2.2 + 6.8 * depth, 0.10 + 0.95 * depth * depth)

    rows = []
    for y in range(N):
        row = bytearray([0])
        for x in range(N):
            k = light[y * N + x]
            a = min(1.0, k)
            hot = max(0.0, min(1.0, k - 1.0))
            for base, accent, top in zip(BG, ACCENT, HOT):
                v = base + (accent - base) * a
                row.append(int(round(v + (top - v) * hot)))
        rows.append(bytes(row))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 2, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(b"".join(rows), 9)) + chunk(b"IEND", b""))
    with open(out, "wb") as f:
        f.write(png)


if __name__ == "__main__":
    main(sys.argv[1])
