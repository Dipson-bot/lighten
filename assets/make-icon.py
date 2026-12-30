"""Draws the app icon: a feather-light green tile with an upward arrow. Usage: python make-icon.py"""
import pathlib
from PIL import Image, ImageDraw
here = pathlib.Path(__file__).parent
S = 1024
im = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(im)
d.rounded_rectangle((40, 40, S - 40, S - 40), 220, fill=(36, 110, 78, 255))
d.polygon([(512, 200), (770, 480), (254, 480)], fill="white")
for y, w in ((540, 150), (670, 110), (780, 70)):
    d.rounded_rectangle((512 - w, y, 512 + w, y + 70), 35, fill="white")
im.resize((512, 512), Image.LANCZOS).save(here / "icon.png")
im.resize((256, 256), Image.LANCZOS).save(here / "icon.ico", sizes=[(n, n) for n in (16, 24, 32, 48, 64, 128, 256)])
(here / "icon-64.rgba").write_bytes(im.resize((64, 64), Image.LANCZOS).tobytes())
