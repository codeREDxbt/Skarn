# Generate Skarn Studio Split Hexagonal Mineral Monolith icon derivatives.
#
# Source-of-truth vector marks:
#   assets/brand/skarn-mark.svg     (32-256px 3-plane beveled monolith)
#   assets/brand/skarn-mark-16.svg  (16-24px simplified optical mark)
#
# Usage:
#   python assets/icons/generate_icons.py
# (Requires Pillow; zero SVG/Cairo native dependencies.)

from io import BytesIO
from pathlib import Path
import shutil
import struct
from PIL import Image, ImageDraw

REF = 64.0
SS = 8  # high supersampling for crisp 30-degree edges on small sizes
HERE = Path(__file__).parent
ROOT = HERE.parent.parent
GPUI_ICONS = ROOT / "apps" / "skarn-gpui" / "assets" / "icons"

HEX_OUTER = [(32, 4), (56, 18), (56, 46), (32, 60), (8, 46), (8, 18)]

LEFT_HALF = [
    (29, 5.75), (8, 18), (8, 46), (29, 58.25),
    (29, 47.26), (36, 43.26), (36, 37.74), (22, 29.74),
    (22, 17.26), (29, 13.26),
]
LEFT_WALL = [(8, 18), (17, 23.25), (17, 40.75), (8, 46)]
LEFT_BOT_BEVEL = [(8, 46), (17, 40.75), (29, 47.75), (29, 58.25)]

RIGHT_HALF = [(64 - x, 64 - y) for x, y in LEFT_HALF]
RIGHT_WALL = [(64 - x, 64 - y) for x, y in LEFT_WALL]

PYRITE_VEIN = [
    (32, 5), (30.55, 14.16), (23.55, 18.16), (23.55, 28.84),
    (37.55, 36.84), (37.55, 44.16), (30.55, 48.16), (32, 59),
    (33.45, 49.84), (40.45, 45.84), (40.45, 35.16), (26.45, 27.16),
    (26.45, 19.84), (33.45, 15.84),
]

SPINE_16 = [
    (32, 4), (32, 15), (25, 19), (25, 28),
    (39, 36), (39, 45), (32, 49), (32, 60),
]

CHANNEL_DARK = (0x12, 0x11, 0x0F, 255)
BASALT_FACE = (0x38, 0x37, 0x35, 255)
BASALT_SMALL = (0x34, 0x32, 0x2E, 255)
BASALT_WALL = (0x24, 0x23, 0x1F, 255)
BASALT_BOT = (0x1C, 0x1B, 0x18, 255)
ALABASTER_FACE = (0xED, 0xEA, 0xE2, 255)
ALABASTER_WALL = (0xD5, 0xD1, 0xC5, 255)
PYRITE = (0xC9, 0xA2, 0x4B, 255)


def scale_pts(pts, k):
    return [(x * k, y * k) for x, y in pts]


def render_mark(size: int, optical_small: bool = False) -> Image.Image:
    """Render the Split Hexagonal Mineral Monolith at `size` px with transparent bg."""
    s = size * SS
    k = s / REF
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    # Dark cleavage channel core strictly inside hexagon
    d.polygon(scale_pts(HEX_OUTER, k), fill=CHANNEL_DARK)

    if optical_small:
        d.polygon(scale_pts(LEFT_HALF, k), fill=BASALT_SMALL)
        d.polygon(scale_pts(RIGHT_HALF, k), fill=ALABASTER_FACE)
        stroke_w = max(1, round(4.0 * k))
        d.line(scale_pts(SPINE_16, k), fill=PYRITE, width=stroke_w, joint="curve")
    else:
        d.polygon(scale_pts(LEFT_HALF, k), fill=BASALT_FACE)
        d.polygon(scale_pts(LEFT_WALL, k), fill=BASALT_WALL)
        d.polygon(scale_pts(LEFT_BOT_BEVEL, k), fill=BASALT_BOT)
        d.polygon(scale_pts(RIGHT_HALF, k), fill=ALABASTER_FACE)
        d.polygon(scale_pts(RIGHT_WALL, k), fill=ALABASTER_WALL)
        d.polygon(scale_pts(PYRITE_VEIN, k), fill=PYRITE)

    return img.resize((size, size), Image.LANCZOS)


def encode_dib_frame(img: Image.Image) -> bytes:
    """Encode an RGBA image as a classic 32-bpp BGRA DIB + 1-bpp AND mask."""
    rgba = img.convert("RGBA")
    w, h = rgba.size
    pixels = rgba.load()

    xor = bytearray()
    and_row_bytes = ((w + 31) // 32) * 4
    and_mask = bytearray()

    for y in range(h - 1, -1, -1):
        row_mask = bytearray(and_row_bytes)
        for x in range(w):
            r, g, b, a = pixels[x, y]
            xor.extend((b, g, r, a))
            if a == 0:
                row_mask[x >> 3] |= 0x80 >> (x & 7)
        and_mask.extend(row_mask)

    header = struct.pack(
        "<IIIHHIIIIII",
        40,  # biSize
        w,  # biWidth
        h * 2,  # biHeight (XOR + AND)
        1,  # biPlanes
        32,  # biBitCount
        0,  # biCompression (BI_RGB)
        len(xor) + len(and_mask),  # biSizeImage
        0,
        0,
        0,
        0,
    )
    return header + bytes(xor) + bytes(and_mask)


def encode_png_frame(img: Image.Image) -> bytes:
    buf = BytesIO()
    img.convert("RGBA").save(buf, format="PNG")
    return buf.getvalue()


def write_windows_ico(path: Path, frames: list[Image.Image]) -> None:
    """Write a spec-compliant Windows ICO: DIB/BMP for <256px, PNG for 256px."""
    blobs: list[bytes] = []
    entries: list[bytes] = []
    offset = 6 + 16 * len(frames)

    for frame in frames:
        w, h = frame.size
        blob = encode_png_frame(frame) if w >= 256 or h >= 256 else encode_dib_frame(frame)
        blobs.append(blob)
        entries.append(
            struct.pack(
                "<BBBBHHII",
                0 if w >= 256 else w,
                0 if h >= 256 else h,
                0,  # color count
                0,  # reserved
                1,  # planes
                32,  # bpp
                len(blob),
                offset,
            )
        )
        offset += len(blob)

    header = struct.pack("<HHH", 0, 1, len(frames))
    path.write_bytes(header + b"".join(entries) + b"".join(blobs))


def main() -> None:
    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = [render_mark(sz, optical_small=(sz <= 24)) for sz in ico_sizes]

    # Save multi-resolution Windows ICO using exact pre-rendered frames:
    # 32-bpp DIB/BMP for 16-128px, PNG for 256px (optical mark at 16px/24px).
    ico_path = HERE / "skarn.ico"
    write_windows_ico(ico_path, frames)

    # Copy identical ICO to apps/skarn-gpui/assets/icons/icon.ico (embedded by build.rs)
    GPUI_ICONS.mkdir(parents=True, exist_ok=True)
    gpui_ico = GPUI_ICONS / "icon.ico"
    shutil.copyfile(ico_path, gpui_ico)

    # Update GPUI PNG icon derivatives
    render_mark(32, optical_small=False).save(GPUI_ICONS / "32x32.png")
    render_mark(128, optical_small=False).save(GPUI_ICONS / "128x128.png")
    render_mark(256, optical_small=False).save(GPUI_ICONS / "icon.png")

    # Inno Setup wizard art (matte basalt ground #131210)
    large = Image.new("RGB", (164, 314), (0x13, 0x12, 0x10))
    mark_large = render_mark(128, optical_small=False)
    large.paste(mark_large, ((164 - 128) // 2, (314 - 128) // 2), mark_large)
    large.save(HERE / "wizard_large.bmp")

    small = Image.new("RGB", (55, 58), (0x13, 0x12, 0x10))
    mark_small = render_mark(44, optical_small=False)
    small.paste(mark_small, ((55 - 44) // 2, (58 - 44) // 2), mark_small)
    small.save(HERE / "wizard_small.bmp")

    for path in (
        ico_path,
        gpui_ico,
        GPUI_ICONS / "32x32.png",
        GPUI_ICONS / "128x128.png",
        GPUI_ICONS / "icon.png",
        HERE / "wizard_large.bmp",
        HERE / "wizard_small.bmp",
    ):
        print(f"wrote {path} ({path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
