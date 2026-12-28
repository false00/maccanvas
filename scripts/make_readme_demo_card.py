"""Render the image that the README demo copies on Windows and pastes on the Mac.

Usage: python make_readme_demo_card.py <output.png>
"""

import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

out = Path(sys.argv[1])
W, H = 1200, 630
START = (0, 120, 212)  # Windows blue
END = (175, 82, 222)  # Apple purple

gradient = Image.new("RGB", (W, H))
pixels = gradient.load()
for y in range(H):
    for x in range(W):
        t = 0.75 * x / W + 0.25 * y / H
        pixels[x, y] = tuple(round(START[i] + (END[i] - START[i]) * t) for i in range(3))

font = ImageFont.truetype(r"C:\Windows\Fonts\segoeuib.ttf", 104)
lines = ["Copied on Windows.", "Pasted on your Mac."]
line_height = 136
top = (H - line_height * len(lines)) // 2 - 6

shadow = Image.new("RGBA", (W, H), (0, 0, 0, 0))
text = Image.new("RGBA", (W, H), (0, 0, 0, 0))
shadow_draw = ImageDraw.Draw(shadow)
text_draw = ImageDraw.Draw(text)
for index, line in enumerate(lines):
    x = (W - text_draw.textlength(line, font=font)) / 2
    y = top + index * line_height
    shadow_draw.text((x, y + 4), line, font=font, fill=(0, 0, 0, 110))
    text_draw.text((x, y), line, font=font, fill=(255, 255, 255, 255))

card = Image.alpha_composite(gradient.convert("RGBA"), shadow.filter(ImageFilter.GaussianBlur(8)))
card = Image.alpha_composite(card, text).convert("RGB")
card.save(out)
print(f"Wrote {out} ({W}x{H})")
