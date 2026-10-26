"""Run SenseMCP over JSON-RPC on a real file: python tests/real.py <exe> <audio> <outdir>"""
import json, subprocess, sys, base64, os
exe, audio, out = sys.argv[1:4]
os.makedirs(out, exist_ok=True)
p = subprocess.Popen([exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
n = 0
def rpc(m, params=None, notify=False):
    global n
    msg = {"jsonrpc": "2.0", "method": m}
    if params is not None: msg["params"] = params
    if not notify: n += 1; msg["id"] = n
    p.stdin.write(json.dumps(msg) + "\n"); p.stdin.flush()
    if notify: return
    while True:
        r = json.loads(p.stdout.readline())
        if r.get("id") == n: return r
def call(name, args, img=None):
    res = rpc("tools/call", {"name": name, "arguments": args})["result"]
    for c in res["content"]:
        if c["type"] == "text": print(c["text"][:int(os.environ.get("MAXC","3000"))])
        else: open(os.path.join(out, img), "wb").write(base64.b64decode(c["data"])); print("image ->", img)
    return res
rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
rpc("notifications/initialized", notify=True)
call("open", {"path": audio})
call("view", {"id": "s1", "kind": "waveform"}, "full.png")
call("view", {"id": "s1", "start": 30, "end": 40, "markers": []}, "z30.png")
r = call("analyze", {"id": "s1", "start": 30, "end": 40, "include": ["onsets", "tempo"], "fps": 30, "band": os.environ.get("BAND", "full")})
d = json.loads(r["content"][0]["text"])
call("view", {"id": "s1", "start": 30, "end": 40, "markers": [o["time"] for o in d["onsets"]["list"]]}, "z30m.png")

# --- G1: kinetics + stereo columns (export_data) and cue_sheet lines
import csv, math
csv_path = os.path.join(os.path.abspath(out), "frames.csv")
call("export_data", {"id": "s1", "path": csv_path, "fps": 24, "overwrite": True})
rows = list(csv.DictReader(open(csv_path)))
assert len(rows) > 24 * 60, len(rows)
for k in ["level", "low", "mid", "high"]:
    v = [float(r[k]) for r in rows]
    assert all(math.isfinite(x) and 0 <= x <= 1 for x in v), k
for k in ["level_vel", "level_acc", "low_vel", "low_acc", "mid_vel", "mid_acc", "high_vel", "high_acc", "width", "width_var", "corr"]:
    assert all(math.isfinite(float(r[k])) for r in rows), k
assert all(-1 <= float(r["corr"]) <= 1 for r in rows)
assert all(0 <= float(r["width"]) <= 4 for r in rows)
print("G1 ok: width mean %.3f corr mean %.3f max |level_acc| %.1f" % (
    sum(float(r["width"]) for r in rows) / len(rows), sum(float(r["corr"]) for r in rows) / len(rows),
    max(abs(float(r["level_acc"])) for r in rows)))
r = call("cue_sheet", {"id": "s1", "fps": 24})
t = r["content"][0]["text"]
assert "acc  :" in t and "wide :" in t and "stereo:" in t
print("cue_sheet bytes", len(t.encode()))

# --- G2: micro-timbre columns
for k in ["zcr", "centroid_hz", "centroid_norm", "crest_db", "spec_crest", "flatness"]:
    assert all(math.isfinite(float(r[k])) for r in rows), k
assert all(0 <= float(r["zcr"]) <= 1 for r in rows)
assert all(0 <= float(r["centroid_hz"]) <= 22050 for r in rows)
assert all(0 <= float(r["centroid_norm"]) <= 1 for r in rows)
assert all(float(r["crest_db"]) >= 0 for r in rows) and all(float(r["spec_crest"]) >= 1 for r in rows)
assert all(0 <= float(r["flatness"]) <= 1 for r in rows)
print("G2 ok: zcr mean %.3f centroid mean %.0f Hz crest mean %.1f dB flatness mean %.3f" % tuple(
    sum(float(r[k]) for r in rows) / len(rows) for k in ["zcr", "centroid_hz", "crest_db", "flatness"]))
t2 = call("cue_sheet", {"id": "s1", "fps": 24})["content"][0]["text"]
assert "cent :" in t2 and "crest:" in t2 and "timbre:" in t2
print([l for l in t2.splitlines() if l.startswith("timbre:")][0])

# --- G3: beat ramps
bi = [(int(r["beat_index"]), float(r["beat_phase"])) for r in rows if r["beat_index"] != ""]
assert len(bi) == len(rows), "beat columns missing"
assert all(0 <= ph < 1 for _, ph in bi)
bad = 0
for (i0, p0), (i1, p1) in zip(bi, bi[1:]):
    if i1 == i0:
        bad += p1 <= p0
    else:
        bad += i1 != i0 + 1
assert bad == 0, "phase not rising within beats: %d" % bad
print("G3 ok: beat_index %d..%d, phase in [0,1), strictly rising within every beat" % (bi[0][0], bi[-1][0]))
p.stdin.close()
