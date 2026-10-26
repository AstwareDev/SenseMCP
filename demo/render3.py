"""Minimal audio-reactive visualizer, driven only by SenseMCP data (export_data JSON).
usage: python -I render2.py <reactive.json> <audio> <cover.png> <logo.png> <out.mp4>
"""
import json, math, subprocess, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont, ImageChops

data_path, audio, cover_p, logo_p, out = sys.argv[1:6]
d = json.load(open(data_path))
W, H, FPS = 1920, 1080, 30
N = len(d["frames"])
dur = d["duration"]

def norm(a):
    return np.clip(np.array(a) / np.percentile(a, 98), 0, 1)
lv = norm([f["level"] for f in d["frames"]])
lo = norm([f["low"] for f in d["frames"]])
mi = norm([f["mid"] for f in d["frames"]])
hi = norm([f["high"] for f in d["frames"]])
slow = np.convolve(lv, np.ones(15) / 15, mode="same")
calm = np.clip((np.percentile(slow, 60) - slow) / 0.25, 0, 1)
calm = np.convolve(calm, np.ones(9) / 9, mode="same")  # ease the colour/size change
bass = [(o["time"], o["strength"]) for o in d["onsets_bass"]]
mids = [(o["time"], o["strength"]) for o in d["onsets"]]

def decay(events, t, tau):
    s = 0.0
    for et, st in events:
        if et <= t:
            s = max(s, st * math.exp(-(t - et) / tau))
    return s

# ---- assets -------------------------------------------------------------
cover = Image.open(cover_p).convert("RGB")
bg = cover.resize((W, W), Image.LANCZOS).crop((0, (W - H) // 2, W, (W - H) // 2 + H))
bg = bg.filter(ImageFilter.GaussianBlur(70))
bg_arr = np.asarray(bg).astype(np.float32) * 0.28
yy, xx = np.mgrid[0:H, 0:W]
vig = 1 - 0.55 * (((xx - W / 2) / (W / 2)) ** 2 + ((yy - H / 2) / (H / 2)) ** 2) / 2
bg_arr *= vig[..., None].astype(np.float32)

CD = 560  # cover diameter
cover_big = cover.resize((CD * 2, CD * 2), Image.LANCZOS)  # keep spare resolution for the pulse scale
mask_big = Image.new("L", (CD * 2, CD * 2), 0)
ImageDraw.Draw(mask_big).ellipse([0, 0, CD * 2 - 1, CD * 2 - 1], fill=255)

logo = Image.open(logo_p).convert("RGBA")
la = np.asarray(logo).copy()
dark = (la[..., :3].sum(axis=2) < 200) & (la[..., 3] > 0)  # black wordmark -> white, orange star stays
la[dark, :3] = 245
logo = Image.fromarray(la)
lh = 40
logo = logo.resize((int(logo.width * lh / logo.height), lh), Image.LANCZOS)

font_t = ImageFont.truetype("C:/Windows/Fonts/bahnschrift.ttf", 26)
font_s = ImageFont.truetype("C:/Windows/Fonts/bahnschrift.ttf", 22)

def spaced(draw, xy, text, font, fill, sp):
    x, y = xy
    for ch in text:
        draw.text((x, y), ch, font=font, fill=fill)
        x += draw.textlength(ch, font=font) + sp

AMBER, ICE = np.array([255, 178, 64]), np.array([200, 225, 255])
cx, cy = W // 2, H // 2 - 10
drops = [k / FPS for k in range(1, N) if calm[k - 1] > 0.5 and calm[k] <= 0.5]
print('drops at', drops, flush=True)
LS = 1000  # ring layer size (drawn at 2x)

ff = subprocess.Popen(
    ["ffmpeg", "-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24",
     "-s", f"{W}x{H}", "-r", str(FPS), "-i", "-", "-i", audio, "-map", "0:v", "-map", "1:a",
     "-c:v", "libx264", "-preset", "slow", "-crf", "19", "-maxrate", "2300k", "-bufsize", "4600k",
     "-pix_fmt", "yuv420p", "-movflags", "+faststart",
     "-c:a", "aac", "-b:a", "160k", "-shortest", out],
    stdin=subprocess.PIPE)

for i in range(N):
    t = i / FPS
    c = float(calm[i])
    kick = min(1.0, decay(bass, t, 0.22) * 1.4)
    flash = max([math.exp(-(t - dt) / 0.35) for dt in drops if dt <= t] + [0.0])
    snare = decay(mids, t, 0.1)
    col = AMBER * (1 - c) + ICE * c
    colt = tuple(int(x) for x in col)

    # background: breathes with level
    frame = np.clip(bg_arr * (0.55 + 0.9 * float(lv[i]) * (1 - 0.5 * c) + 0.9 * kick * (1 - c) + 1.2 * flash), 0, 255).astype(np.uint8)
    img = Image.fromarray(frame)

    # ring layer, drawn at 2x then reduced = clean anti-aliasing
    L = Image.new("RGBA", (LS * 2, LS * 2), (0, 0, 0, 0))
    ld = ImageDraw.Draw(L)
    R = (300 + 18 * float(lo[i]) + 34 * kick + 60 * flash - 30 * c) * 2
    # soft expanding ripples on strong bass hits
    for et, st in bass:
        age = t - et
        if st > 0.3 and 0 <= age < 1.0:
            rr = R + age * 1100
            a = int(255 * (1 - age / 1.0) ** 1.5 * min(1, st * 1.5))
            ld.ellipse([LS - rr, LS - rr, LS + rr, LS + rr], outline=colt + (a,), width=7)
    # main ring: three bands -> three angular harmonics, slowly rotating
    amp = (1 - 0.55 * c) * 130
    pts = []
    for k in range(361):
        th = k / 360 * 2 * math.pi
        s = (float(lo[i]) * 0.55 * math.cos(2 * th + t * 0.6)
             + float(mi[i]) * 0.30 * math.cos(5 * th - t * 0.9)
             + float(hi[i]) * 0.22 * math.cos(11 * th + t * 1.7))
        r = R + amp * s
        pts.append((LS + r * math.cos(th), LS + r * math.sin(th)))
    for k in range(96):
        th = k / 96 * 2 * math.pi
        u = k / 96
        wl = max(0, math.cos(u * 2 * math.pi)) ** 1.5
        wm = max(0, math.cos((u - 0.33) * 2 * math.pi)) ** 1.5
        wh = max(0, math.cos((u - 0.66) * 2 * math.pi)) ** 1.5
        a_ = (float(lo[i]) * wl + float(mi[i]) * wm + float(hi[i]) * wh) * (0.6 + 0.4 * math.sin(k * 1.9 + t * 11))
        r0 = R + amp * 0.55 + 40
        r1 = r0 + 14 + a_ * (170 - 90 * c) + 80 * kick
        ld.line([(LS + r0 * math.cos(th), LS + r0 * math.sin(th)), (LS + r1 * math.cos(th), LS + r1 * math.sin(th))], fill=colt + (255,), width=7)
    ld.line(pts, fill=colt + (255,), width=8 + int(14 * kick) + int(10 * flash), joint="curve")
    L = L.resize((LS, LS), Image.LANCZOS)
    glow = L.filter(ImageFilter.GaussianBlur(18))
    shx, shy = int(10 * kick * math.sin(i * 7.1)), int(10 * kick * math.cos(i * 5.3))
    ox, oy = cx - LS // 2 + shx, cy - LS // 2 + shy
    img.paste(glow, (ox, oy), glow)
    img.paste(L, (ox, oy), L)

    # cover disc, pops on kick
    sc = 1 + 0.10 * kick + 0.03 * snare + 0.08 * flash - 0.03 * c
    d_px = int(CD * sc)
    disc = cover_big.resize((d_px, d_px), Image.LANCZOS)
    m = mask_big.resize((d_px, d_px), Image.LANCZOS)
    if c > 0:  # slightly dim during the breakdown
        disc = Image.eval(disc, lambda v: int(v * (1 - 0.25 * c)))
    img.paste(disc, (cx - d_px // 2 + shx, cy - d_px // 2 + shy), m)

    dr = ImageDraw.Draw(img)
    spaced(dr, (80, 70), "MONTAGEM ZORA", font_t, (235, 235, 235), 5)
    spaced(dr, (80, 106), "SLOWED  ·  101.9 BPM", font_s, (150, 150, 155), 3)

    # progress line
    y0 = H - 90
    dr.line([(80, y0), (W - 80, y0)], fill=(70, 70, 75), width=2)
    px = 80 + t / dur * (W - 160)
    dr.line([(80, y0), (px, y0)], fill=colt, width=3)
    dr.ellipse([px - 5, y0 - 5, px + 5, y0 + 5], fill=(255, 255, 255))

    # credit
    cxl = W - 80 - logo.width
    img.paste(logo, (cxl, H - 60 - lh // 2 + 2), logo)
    tw = dr.textlength("Made by", font=font_s)
    dr.text((cxl - tw - 14, H - 60 - 12), "Made by", font=font_s, fill=(150, 150, 155))

    ff.stdin.write(img.tobytes())
    if i % 150 == 0:
        print(f"frame {i}/{N}", flush=True)

ff.stdin.close()
ff.wait()
