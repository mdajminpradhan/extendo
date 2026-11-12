"""Generate the app icon (1024px) and menu-bar template icon with the stdlib only."""
import struct, sys, zlib

def png(path, w, h, px):
    raw = b"".join(b"\0" + b"".join(bytes(px(x, y)) for x in range(w)) for y in range(h))
    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
    open(path, "wb").write(data)

def rr(x, y, x0, y0, x1, y1, r):
    """Inside a rounded rectangle."""
    if not (x0 <= x <= x1 and y0 <= y <= y1):
        return False
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r

def app_icon(x, y):
    s = 1024
    if not rr(x, y, 100, 100, s - 100, s - 100, 180):
        return (0, 0, 0, 0)
    # background gradient
    t = y / s
    bg = (int(30 + 20 * t), int(40 + 30 * t), int(90 + 80 * t), 255)
    # two screens: big one (Mac) and small one (tablet) to the right
    if rr(x, y, 200, 300, 640, 620, 30):
        return (235, 240, 255, 255) if not rr(x, y, 225, 325, 615, 595, 14) else (70, 130, 255, 255)
    if 380 <= x <= 460 and 620 <= y <= 700 or 320 <= x <= 520 and 700 <= y <= 730:
        return (235, 240, 255, 255)
    if rr(x, y, 680, 400, 860, 680, 26):
        return (235, 240, 255, 255) if not rr(x, y, 700, 420, 840, 660, 10) else (120, 220, 180, 255)
    return bg

def tray(x, y):
    # 44x44 template: monitor outline + small tablet, black on transparent
    on = (rr(x, y, 4, 9, 30, 29, 3) and not rr(x, y, 7, 12, 27, 26, 1)) or (14 <= x <= 20 and 29 <= y <= 33) or (10 <= x <= 24 and 33 <= y <= 35)
    on = on or (rr(x, y, 31, 15, 41, 33, 2) and not rr(x, y, 33, 17, 39, 31, 1))
    return (0, 0, 0, 255) if on else (0, 0, 0, 0)

out = sys.argv[1]
png(f"{out}/app-icon.png", 1024, 1024, app_icon)
png(f"{out}/tray.png", 44, 44, tray)
