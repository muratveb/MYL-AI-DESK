"""Zero-dependency PNG + ICO icon generator for MYL AI DESK."""
import math
import os
import struct
import zlib

OUT_DIR = os.path.join(os.path.dirname(os.path.dirname(__file__)), "src-tauri", "icons")
os.makedirs(OUT_DIR, exist_ok=True)


def clamp(v, lo=0.0, hi=1.0):
    return max(lo, min(hi, v))


def mix(c1, c2, t):
    t = clamp(t)
    return tuple(c1[i] * (1.0 - t) + c2[i] * t for i in range(4))


def sd_rounded_box(px, py, cx, cy, hw, hh, r):
    dx = abs(px - cx) - hw + r
    dy = abs(py - cy) - hh + r
    return math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - r


def render_pixel(x, y, size):
    u = (x + 0.5) / size
    v = (y + 0.5) / size

    # Base rounded square card (dark slate #0b1222 -> #111c33)
    d_bg = sd_rounded_box(u, v, 0.5, 0.5, 0.46, 0.46, 0.21)
    if d_bg > 0.015:
        return (0, 0, 0, 0)
    alpha_bg = clamp(1.0 - d_bg / 0.012)

    top_col = (15, 23, 42, 255)      # slate-900
    bot_col = (7, 11, 22, 255)       # deep navy
    col = list(mix(top_col, bot_col, v * 0.9 + u * 0.1))

    # Subtle radial glow behind emblem
    glow_dist = math.hypot(u - 0.5, v - 0.46)
    glow = math.exp(-glow_dist * glow_dist * 11.0) * 0.35
    col[0] += 56 * glow
    col[1] += 189 * glow
    col[2] += 248 * glow

    # Subtle outer border highlight
    border = math.exp(-abs(d_bg + 0.012) * 160.0) * 0.55
    col[0] += 56 * border
    col[1] += 189 * border
    col[2] += 248 * border

    # Monitor outer frame (stroke)
    d_mon = sd_rounded_box(u, v, 0.5, 0.44, 0.28, 0.20, 0.045)
    stroke_mon = clamp(1.0 - (abs(d_mon) - 0.022) / 0.012)
    sky = (56, 189, 248, 255)
    teal = (45, 212, 191, 255)
    accent = mix(sky, teal, clamp((u - 0.22) / 0.56))
    if stroke_mon > 0:
        col = list(mix(col, accent, stroke_mon))

    # Monitor stand
    d_stem = sd_rounded_box(u, v, 0.5, 0.70, 0.028, 0.055, 0.01)
    d_base = sd_rounded_box(u, v, 0.5, 0.76, 0.135, 0.018, 0.012)
    stand = clamp(1.0 - min(d_stem, d_base) / 0.01)
    if stand > 0:
        col = list(mix(col, (148, 197, 255, 255), stand))

    # Inner AI spark / diamond + diagonal connection chevron inside screen
    dx = abs(u - 0.5)
    dy = abs(v - 0.44)
    spark = math.hypot(max(dx - 0.0, 0.0), max(dy - 0.0, 0.0))
    # 4-point star equation
    star = (dx ** 0.55 + dy ** 0.55) - 0.27
    star_cov = clamp(1.0 - star / 0.04)
    # Also soft glow on the star
    star_glow = math.exp(-spark * spark * 65.0) * 0.45
    col[0] += 213 * star_glow
    col[1] += 255 * star_glow
    col[2] += 246 * star_glow
    if star_cov > 0:
        col = list(mix(col, (224, 252, 255, 255), star_cov))

    return (
        int(clamp(col[0], 0, 255)),
        int(clamp(col[1], 0, 255)),
        int(clamp(col[2], 0, 255)),
        int(clamp(alpha_bg * 255, 0, 255)),
    )


def make_png(size):
    raw = bytearray()
    for y in range(size):
        raw.append(0)
        for x in range(size):
            r, g, b, a = render_pixel(x, y, size)
            raw.extend((r, g, b, a))

    def chunk(tag, data):
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), 9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def make_ico(png_blobs):
    header = struct.pack("<HHH", 0, 1, len(png_blobs))
    entries = bytearray()
    offset = 6 + 16 * len(png_blobs)
    for size, blob in png_blobs:
        w = 0 if size >= 256 else size
        h = 0 if size >= 256 else size
        entries.extend(struct.pack("<BBBBHHII", w, h, 0, 0, 1, 32, len(blob), offset))
        offset += len(blob)
    return header + bytes(entries) + b"".join(b for _, b in png_blobs)


def main():
    p32 = make_png(32)
    p128 = make_png(128)
    p256 = make_png(256)
    p16 = make_png(16)
    p48 = make_png(48)

    with open(os.path.join(OUT_DIR, "32x32.png"), "wb") as f:
        f.write(p32)
    with open(os.path.join(OUT_DIR, "128x128.png"), "wb") as f:
        f.write(p128)
    with open(os.path.join(OUT_DIR, "128x128@2x.png"), "wb") as f:
        f.write(p256)
    with open(os.path.join(OUT_DIR, "icon.png"), "wb") as f:
        f.write(p256)
    with open(os.path.join(OUT_DIR, "icon.ico"), "wb") as f:
        f.write(make_ico([(16, p16), (32, p32), (48, p48), (128, p128), (256, p256)]))
    print("Generated icons in", OUT_DIR)


if __name__ == "__main__":
    main()
