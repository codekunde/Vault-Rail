"""Writes assets/vault-rail.ico, Vault Rail's icon, at the sizes Windows uses. It is the only copy of the
icon: build.rs puts it into the exe as icon resource 1, and the app gives that resource to its window
(`platform::windows::set_window_icons`), so the title bar, taskbar and Alt-Tab show the sizes drawn here.

The drawing (chosen by the owner 2026-12-15, concept D of four): the app itself, on a dark rounded square.
On the left the rail as three vault slots, the middle one active in the accent colour; on the right the
vault's window as an accent outline. From 40 px up it is drawn from one design on a 256-unit grid; from 16
to 32 px the slots don't survive, so the rail is one filled panel and every edge sits on whole pixels to
stay sharp on the taskbar. Smoothed by supersampling. Pure Python, no packages needed.

Run from the repo root: python assets/make_icon.py [--png-dir DIR]   (--png-dir also writes each size as a PNG)
"""
import argparse
import os
import struct
import zlib

SIZES = [16, 20, 24, 32, 40, 48, 64, 256]
SS = 8  # samples per pixel along each axis

TOP = (0x2A, 0x2E, 0x37)     # gradient, top of the square
BOTTOM = (0x15, 0x17, 0x1C)  # gradient, bottom of the square (the rail's background)
RIM = (0x3A, 0x3F, 0x4A)     # thin edge, so the square shows on a dark taskbar
ACCENT = (0xA7, 0x8B, 0xFA)  # active slot, rail and pane outline (the app's accent)
SLOT_IDLE = (0x6B, 0x72, 0x80)  # the other slots (the not-running ring's grey)


def in_round_rect(x, y, x0, y0, x1, y1, r):
    if not (x0 <= x <= x1 and y0 <= y <= y1):
        return False
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def geometry(s):
    """Base square, rail boxes (box, colour, radius), pane (box, line width, radius) in pixels for size s."""
    k = s / 256
    if s <= 32:
        # Whole pixels: one filled rail; outline 1 px at 16 and 20, 2 px above.
        m = max(1, int(16 * k))
        top, bottom = round(64 * k), s - round(64 * k)
        rail = [((round(52 * k), top, round(100 * k), bottom), ACCENT, 10 * k)]
        pane = ((round(120 * k), top, s - round(52 * k), bottom), 1 if s <= 20 else 2, 10 * k)
        return (m, m, s - m, s - m, 52 * k), rail, pane
    rail = [((40 * k, y0 * k, 104 * k, (y0 + 36) * k), ACCENT if i == 1 else SLOT_IDLE, 8 * k)
            for i, y0 in enumerate((60, 110, 160))]
    pane = ((120 * k, 60 * k, 204 * k, 196 * k), max(2, round(16 * k)), 14 * k)
    return (16 * k, 16 * k, 240 * k, 240 * k, 52 * k), rail, pane


def render(s):
    (bx0, by0, bx1, by1, br), rail, ((px0, py0, px1, py1), lw, pr) = geometry(s)
    rim = max(1.0, s / 128)
    n = SS * SS
    rows = []
    for y in range(s):
        row = bytearray([0])  # PNG filter: none
        for x in range(s):
            r = g = b = a = 0.0
            for sy in range(SS):
                for sx in range(SS):
                    fx, fy = x + (sx + 0.5) / SS, y + (sy + 0.5) / SS
                    if not in_round_rect(fx, fy, bx0, by0, bx1, by1, br):
                        continue
                    t = min(max((fy - by0) / (by1 - by0), 0.0), 1.0)
                    col = [TOP[i] + (BOTTOM[i] - TOP[i]) * t for i in range(3)]
                    hit = next((c for box, c, rr in rail if in_round_rect(fx, fy, *box, rr)), None)
                    if not in_round_rect(fx, fy, bx0 + rim, by0 + rim, bx1 - rim, by1 - rim, max(0.0, br - rim)):
                        col = list(RIM)
                    elif hit:
                        col = list(hit)
                    elif in_round_rect(fx, fy, px0, py0, px1, py1, pr) and not in_round_rect(
                        fx, fy, px0 + lw, py0 + lw, px1 - lw, py1 - lw, max(0.0, pr - lw)
                    ):
                        col = list(ACCENT)
                    r += col[0]
                    g += col[1]
                    b += col[2]
                    a += 1
            if a == 0:
                row += bytes(4)
            else:
                row += bytes([round(r / a), round(g / a), round(b / a), round(255 * a / n)])
        rows.append(bytes(row))
    return b"".join(rows)


def png(s):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", s, s, 8, 6, 0, 0, 0)  # 8-bit RGBA
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(render(s), 9)) + chunk(b"IEND", b"")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--png-dir")
    args = p.parse_args()

    images = [png(s) for s in SIZES]
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for s, data in zip(SIZES, images):
        dim = 0 if s >= 256 else s
        out += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    out += b"".join(images)
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "vault-rail.ico")
    with open(path, "wb") as f:
        f.write(out)
    if args.png_dir:
        os.makedirs(args.png_dir, exist_ok=True)
        for s, data in zip(SIZES, images):
            with open(os.path.join(args.png_dir, f"D-{s}.png"), "wb") as f:
                f.write(data)
    print(f"wrote {path} ({len(out)} bytes, sizes {SIZES})")


if __name__ == "__main__":
    main()
