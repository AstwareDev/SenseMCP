"""Audio-reactive motion graphic driven only by SenseMCP data.
usage: python -I render.py <reactive.json> <audio.mp3> <out.mp4>
"""
import json, math, subprocess, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

data_path, audio, out = sys.argv[1:4]
d = json.load(open(data_path))
W, H, FPS = 1280, 720, 30
N = len(d["frames"])
lv = np.array([f["level"] for f in d["frames"]])
lo = np.array([f["low"] for f in d["frames"]])
mi = np.array([f["mid"] for f in d["frames"]])
hi = np.array([f["high"] for f in d["frames"]])
beats = [b["time"] for b in d["tempo"]["beats"]]
bass = [(o["time"], o["strength"]) for o in d["onsets_bass"]]
mids = [(o["time"], o["strength"]) for o in d["onsets"]]
dur = d["duration"]

def norm(a):
    return np.clip(a / np.percentile(a, 98), 0, 1)
lo, mi, hi, lv = map(norm, (lo, mi, hi, lv))
# slow envelope of level -> detects the breakdown (calm) vs drop (full)
k = np.ones(15) / 15
slow = np.convolve(lv, k, mode="same")
calm = np.clip((np.percentile(slow, 60) - slow) / 0.25, 0, 1)

def decay(events, t, tau):
    s = 0.0
    for et, st in events:
        if et <= t:
            s = max(s, st * math.exp(-(t - et) / tau))
    return s

def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3))

HOT, COOL = (255, 60, 120), (60, 170, 255)
cx, cy = W // 2, H // 2 - 20

ff = subprocess.Popen(
    ["ffmpeg", "-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24",
     "-s", f"{W}x{H}", "-r", str(FPS), "-i", "-", "-i", audio, "-map", "0:v", "-map", "1:a",
     "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18", "-c:a", "aac", "-b:a", "192k",
     "-shortest", out],
    stdin=subprocess.PIPE)

rng = np.random.default_rng(7)
parts = []  # (angle, radius, speed, life)
for i in range(N):
    t = i / FPS
    c = calm[i]
    kick = decay(bass, t, 0.18)
    snare = decay(mids, t, 0.12)
    # beat phase 0..1
    bp = 0.0
    for b in beats:
        if b <= t:
            bp = (t - b) / 0.589
    pulse = math.exp(-bp * 4)
    col = lerp(HOT, COOL, c)
    bg = lerp((10, 6, 20), (4, 10, 28), c)

    img = Image.new("RGB", (W, H), bg)
    glow = Image.new("RGB", (W, H), (0, 0, 0))
    g = ImageDraw.Draw(glow)
    dr = ImageDraw.Draw(img)

    # radial bars: 120 bars, sectors = low / mid / high (the 3 measured bands), smoothed seams
    nb = 120
    base_r = 150 + 40 * lo[i] + 25 * kick
    for j in range(nb):
        a = j / nb * 2 * math.pi - math.pi / 2
        u = j / nb
        # blend bands around the circle so seams are smooth
        w_lo = max(0, math.cos((u - 0.0) * 2 * math.pi)) ** 1.5
        w_mi = max(0, math.cos((u - 0.33) * 2 * math.pi)) ** 1.5
        w_hi = max(0, math.cos((u - 0.66) * 2 * math.pi)) ** 1.5
        wob = 0.75 + 0.25 * math.sin(j * 1.7 + t * 9)
        amp = (lo[i] * w_lo + mi[i] * w_mi + hi[i] * w_hi) * wob
        ln = 8 + amp * (130 - 70 * c)
        x0, y0 = cx + math.cos(a) * base_r, cy + math.sin(a) * base_r
        x1, y1 = cx + math.cos(a) * (base_r + ln), cy + math.sin(a) * (base_r + ln)
        bc = lerp(col, (255, 255, 255), min(1, amp * 0.6))
        dr.line([(x0, y0), (x1, y1)], fill=bc, width=4)
        g.line([(x0, y0), (x1, y1)], fill=bc, width=8)

    # shockwave rings on each bass onset
    for et, st in bass:
        age = t - et
        if 0 <= age < 0.9:
            r = base_r + age * 700
            a = 1 - age / 0.9
            rc = tuple(int(x * a * st) for x in col)
            g.ellipse([cx - r, cy - r, cx + r, cy + r], outline=rc, width=6)
            dr.ellipse([cx - r, cy - r, cx + r, cy + r], outline=rc, width=2)

    # core disc pulses on the beat grid
    cr = 70 + 40 * pulse + 30 * kick - 25 * c
    g.ellipse([cx - cr, cy - cr, cx + cr, cy + cr], fill=col)
    dr.ellipse([cx - cr, cy - cr, cx + cr, cy + cr], fill=lerp(col, (255, 255, 255), 0.35 * pulse + 0.4 * snare))

    # sparks on snares/hats
    if snare > 0.5:
        for _ in range(int(6 * snare)):
            parts.append([rng.uniform(0, 2 * math.pi), base_r + 20, rng.uniform(6, 16), 1.0])
    for p in parts:
        p[1] += p[2]; p[3] -= 0.05
        if p[3] > 0:
            x, y = cx + math.cos(p[0]) * p[1], cy + math.sin(p[0]) * p[1]
            s = 3 * p[3]
            dr.ellipse([x - s, y - s, x + s, y + s], fill=lerp(bg, (255, 255, 255), p[3]))
    parts = [p for p in parts if p[3] > 0]

    img = Image.blend(img, Image.eval(glow.filter(ImageFilter.GaussianBlur(14)), lambda v: min(255, v * 2)).convert("RGB"), 0.0)
    from PIL import ImageChops
    img = ImageChops.add(img, glow.filter(ImageFilter.GaussianBlur(14)))
    dr = ImageDraw.Draw(img)

    # flash on the drop (calm -> not calm)
    if i > 0 and calm[i - 1] > 0.5 and c < 0.5:
        parts.clear()
    # bottom: timeline with beat ticks and bass-onset marks
    y0 = H - 70
    dr.rectangle([60, y0, W - 60, y0 + 2], fill=(70, 70, 90))
    for b in beats:
        x = 60 + b / dur * (W - 120)
        dr.line([(x, y0 - 6), (x, y0 + 8)], fill=(90, 90, 120), width=1)
    for et, st in bass:
        x = 60 + et / dur * (W - 120)
        dr.line([(x, y0 - 14 * st), (x, y0)], fill=lerp(col, (120, 120, 140), 0.5), width=1)
    px = 60 + t / dur * (W - 120)
    dr.line([(px, y0 - 30), (px, y0 + 20)], fill=(255, 255, 255), width=2)

    # edge vignette flash on kick
    if kick > 0.05:
        ov = Image.new("RGB", (W, H), tuple(int(x * kick * 0.18) for x in col))
        img = ImageChops.add(img, ov)

    ff.stdin.write(img.tobytes())
    if i % 150 == 0:
        print(f"frame {i}/{N}", flush=True)

ff.stdin.close()
ff.wait()
