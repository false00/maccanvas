"""Composite the README demo overlays onto captured frames and encode the GIF.

Usage: python render_readme_demo.py <output-dir> <take-name>

Reads <take-name>.bgra and <take-name>.json written by Record-ReadmeDemo.ps1. Optional
JSON keys, added by hand after reviewing a take, adjust the result without recapturing:
  "end": ms      stop after the last frame captured by this time
  "hold": s      then freeze that frame for this many seconds of playback
  "blur": [{"rect": [x, y, w, h], "from": ms, "until": ms}]  hide private text
  "patches": [{"rect": [x, y, w, h], "until": ms, "source": ms}]  copy a region
             from a later frame over earlier frames
Rectangles are in GIF pixels. "until" is optional for blurs.
"""

import json
import subprocess
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

work = Path(sys.argv[1])
name = sys.argv[2]
meta = json.loads((work / f"{name}.json").read_text(encoding="utf-8-sig"))
W, H, N = meta["width"], meta["height"], meta["frames"]
raw = (work / f"{name}.bgra").read_bytes()
FRAME = W * H * 4
times = meta["times"]
fps = max(18.0, min(30.0, meta["capture_fps"] * 2))
vx, vy, vw, vh = meta["video"]
BLUE = (0, 122, 255)
S = 3
font = ImageFont.truetype(r"C:\Windows\Fonts\seguisb.ttf", 15 * S)
# macOS-style arrow, tip at the origin, in GIF pixels.
ARROW = [(0, 0), (0, 16.5), (4.1, 12.8), (6.9, 19.0), (9.4, 18.0), (6.7, 12.0), (11.8, 12.0)]


def frame_at(t):
    return next((i for i, captured in enumerate(times) if captured >= t), N - 1)


# Optional trim: stop at the last frame captured by "end" (ms), then freeze that frame
# for "hold" seconds of playback so the final result stays readable.
if "end" in meta:
    N = max(i for i, captured in enumerate(times) if captured <= meta["end"]) + 1
HOLD = round(meta.get("hold", 0) * fps)


def ease_out(t):
    t = max(0.0, min(1.0, t))
    return 1 - (1 - t) ** 3


events = [dict(event, frame=frame_at(event["t"])) for event in meta["events"]]


def inside_video(x, y):
    return vx <= x < vx + vw and vy <= y < vy + vh


def draw_keys(draw, keys, alpha, center_x):
    pad, key_h, gap, hud = 12, 30, 8, 10
    widths = [max(30.0, draw.textlength(k, font=font) / S + 2 * pad) for k in keys]
    plus = draw.textlength("+", font=font) / S
    total = sum(widths) + (len(keys) - 1) * (plus + 2 * gap)
    x0 = min(max(center_x - total / 2 - hud, vx + 8), vx + vw - total - 2 * hud - 8)
    y1 = vy + vh - 26
    y0 = y1 - key_h - 2 * hud
    draw.rounded_rectangle(
        [x0 * S, y0 * S, (x0 + total + 2 * hud) * S, y1 * S], radius=14 * S, fill=(28, 28, 30, int(205 * alpha))
    )
    x, top = x0 + hud, y0 + hud
    for index, (key, width) in enumerate(zip(keys, widths)):
        draw.rounded_rectangle(
            [x * S, top * S, (x + width) * S, (top + key_h) * S], radius=7 * S, fill=(250, 250, 252, int(240 * alpha))
        )
        label = draw.textlength(key, font=font) / S
        draw.text(((x + (width - label) / 2) * S, (top + key_h / 2) * S), key, font=font,
                  fill=(28, 28, 30, int(255 * alpha)), anchor="lm")
        x += width
        if index < len(keys) - 1:
            draw.text(((x + gap) * S, (top + key_h / 2) * S), "+", font=font,
                      fill=(255, 255, 255, int(235 * alpha)), anchor="lm")
            x += plus + 2 * gap


def overlay(i):
    cx, cy = meta["cursor"][i]
    show_cursor = 0 <= cx < W and 0 <= cy < H and not inside_video(cx, cy)
    active = [e for e in events if e["frame"] - 6 <= i <= e["frame"] + 18]
    if not show_cursor and not active:
        return None
    layer = Image.new("RGBA", (W * S, H * S), (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    for e in active:
        f = e["frame"]
        if e.get("ring") and f - 6 <= i <= f + 10:
            x, y, w, h = e["ring"]
            strength = ease_out((i - f + 6) / 6) if i <= f else 1 - ease_out((i - f) / 10)
            glow = Image.new("RGBA", layer.size, (0, 0, 0, 0))
            ImageDraw.Draw(glow).rounded_rectangle(
                [(x - 5) * S, (y - 5) * S, (x + w + 5) * S, (y + h + 5) * S],
                radius=12 * S, outline=BLUE + (int(150 * strength),), width=6 * S,
            )
            layer = Image.alpha_composite(layer, glow.filter(ImageFilter.GaussianBlur(4 * S)))
            draw = ImageDraw.Draw(layer)
            flash = 1.0 if i == f else 0.5 if i == f + 1 else 0.0
            draw.rounded_rectangle(
                [(x - 4) * S, (y - 4) * S, (x + w + 4) * S, (y + h + 4) * S], radius=11 * S,
                fill=BLUE + (int(min(110, 30 * strength + 70 * flash)),),
                outline=BLUE + (int(240 * max(strength, flash)),), width=int(2.5 * S),
            )
        if e["kind"] == "click" and f <= i <= f + 8:
            progress = (i - f) / 8
            px, py = e["at"]
            radius = (6 + 18 * ease_out(progress)) * S
            draw.ellipse([px * S - radius, py * S - radius, px * S + radius, py * S + radius],
                         outline=BLUE + (int(230 * (1 - progress) ** 1.3),), width=max(2, int((3 - 1.5 * progress) * S)))
            if i <= f + 1:
                draw.ellipse([(px - 5) * S, (py - 5) * S, (px + 5) * S, (py + 5) * S], fill=BLUE + (110,))
        if e["kind"] == "keys" and f - 2 <= i <= f + 18:
            # Show the keys under the spot that was just clicked, where the paste lands.
            clicks = [c for c in events if c["kind"] == "click" and c["t"] <= e["t"]]
            center_x = clicks[-1]["at"][0] if clicks else vx + vw / 2
            draw_keys(draw, e["keys"], max(0.0, min(1.0, (i - f + 3) / 3, (f + 19 - i) / 4)), center_x)
    if show_cursor:
        points = [((cx + x) * S, (cy + y) * S) for x, y in ARROW]
        draw.polygon(points, fill=(0, 0, 0, 255), outline=(255, 255, 255, 255), width=int(1.4 * S))
    return layer.resize((W, H), Image.Resampling.LANCZOS)


keys_t = next((e["t"] for e in meta["events"] if e["kind"] == "keys"), 0)
clicks = [e["t"] for e in meta["events"] if e["kind"] == "click"]
picks = {0: "a-start", frame_at(1500): "b-scroll", frame_at(keys_t): "c-keys",
         frame_at(keys_t + 1500): "d-pasted", N - 1: "z-end"}
for index, t in enumerate(clicks[1:], start=1):
    picks[frame_at(t + 900)] = f"e{index}-after-click"

rendered = work / f"{name}.rgb"
# Optional patches copy a still region from a later frame over earlier frames, e.g. to
# remove a focus ring left by UI Automation before the first click into the canvas.
patches = [(p["rect"], frame_at(p["until"]), frame_at(p["source"])) for p in meta.get("patches", [])]
# Optional blurs hide private text (rect in GIF pixels) between "from" and "until" ms.
blurs = [(b["rect"], b.get("from", 0), b.get("until", float("inf"))) for b in meta.get("blur", [])]
with rendered.open("wb") as out:
    for i in range(N):
        image = Image.frombuffer("RGBA", (W, H), raw[i * FRAME:(i + 1) * FRAME], "raw", "BGRA", 0, 1).convert("RGB")
        for (px, py, pw, ph), until, source in patches:
            if i < until:
                donor = Image.frombuffer("RGBA", (W, H), raw[source * FRAME:(source + 1) * FRAME], "raw", "BGRA", 0, 1)
                image.paste(donor.convert("RGB").crop((px, py, px + pw, py + ph)), (px, py))
        for (bx, by, bw, bh), start, stop in blurs:
            if start <= times[i] < stop:
                box = (round(bx), round(by), round(bx + bw), round(by + bh))
                image.paste(image.crop(box).filter(ImageFilter.GaussianBlur(5)), box[:2])
        layer = overlay(i)
        if layer is not None:
            image = Image.alpha_composite(image.convert("RGBA"), layer).convert("RGB")
        if i in picks:
            image.save(work / f"{name}-kf-{picks[i]}.png")
        out.write(image.tobytes())
    for _ in range(HOLD):
        out.write(image.tobytes())

palette = work / f"{name}-palette.png"
gif = work / f"{name}.gif"
source = ["-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{W}x{H}", "-r", f"{fps:.2f}", "-i", str(rendered)]
subprocess.run(["ffmpeg", "-y", "-loglevel", "error", *source,
                "-vf", "palettegen=max_colors=256:stats_mode=diff", str(palette)], check=True)
subprocess.run(["ffmpeg", "-y", "-loglevel", "error", *source, "-i", str(palette),
                "-lavfi", "[0:v][1:v]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle",
                "-loop", "0", str(gif)], check=True)
rendered.unlink()
palette.unlink()
print(f"Encoded {gif.name}: {gif.stat().st_size / 1048576:.2f} MB, {N + HOLD} frames at {fps:.2f} fps ({(N + HOLD) / fps:.1f} s)")
