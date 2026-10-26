"""Synthetic-signal checks of the AV metrics: python -I tests/synth_av.py <abs path to exe>"""
import csv, json, math, os, subprocess, sys, tempfile

exe = sys.argv[1]
p = subprocess.Popen([exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
n = 0


def rpc(m, params=None, notify=False):
    global n
    msg = {"jsonrpc": "2.0", "method": m}
    if params is not None:
        msg["params"] = params
    if not notify:
        n += 1
        msg["id"] = n
    p.stdin.write(json.dumps(msg) + "\n")
    p.stdin.flush()
    if notify:
        return None
    while True:
        r = json.loads(p.stdout.readline())
        if r.get("id") == n:
            return r


def call(name, args):
    res = rpc("tools/call", {"name": name, "arguments": args})["result"]
    assert not res.get("isError"), (name, res)
    return res["content"][0]["text"]


rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
rpc("notifications/initialized", notify=True)
tmp = tempfile.mkdtemp(prefix="synth_av_")
FPS = 24
RATE = 44100
FLOAT_COLS = None


def frames(sid, **extra):
    path = os.path.join(tmp, sid + ".csv")
    call("export_data", dict({"id": sid, "path": path, "fps": FPS, "overwrite": True}, **extra))
    rows = list(csv.DictReader(open(path)))
    global FLOAT_COLS
    FLOAT_COLS = [k for k in rows[0] if k not in ("beat_index", "beat_phase")]
    return rows


def col(rows, k, lo=None, hi=None):
    v = [float(r[k]) for r in rows]
    assert all(math.isfinite(x) for x in v), "non-finite in " + k
    if lo is not None:
        assert all(lo <= x <= hi for x in v), "%s outside [%s,%s]: %s" % (k, lo, hi, (min(v), max(v)))
    return v


def common_ranges(rows):
    for k in ("level", "low", "mid", "high"):
        col(rows, k, 0, 1)
    for k in FLOAT_COLS:
        col(rows, k)  # finite
    col(rows, "zcr", 0, 1)
    col(rows, "centroid_hz", 0, RATE / 2)
    col(rows, "centroid_norm", 0, 1)
    col(rows, "corr", -1, 1)
    col(rows, "width", 0, 4)
    col(rows, "crest_db", 0, 200)
    col(rows, "spec_crest", 1, 1e6)
    col(rows, "flatness", 0, 1)


def mid(v):
    return v[len(v) // 4: -len(v) // 4]


def avg(v):
    return sum(v) / len(v)


# 1. 1 kHz sine, stereo (identical channels), at -6 dB, 4 s
call("new_sound", {"duration": 4, "sample_rate": RATE, "channels": 2, "name": "sine"})
call("edit", {"id": "s1", "ops": [{"op": "tone", "at": 0, "duration": 3.99, "freq": 1000, "gain_db": -6}]})
r = frames("s1")
common_ranges(r)
assert abs(avg(mid(col(r, "zcr"))) - 2000 / RATE) < 0.004, "sine ZCR should be 2f/rate"
assert abs(avg(mid(col(r, "centroid_hz"))) - 1000) < 80, "sine centroid"
assert abs(avg(mid(col(r, "crest_db"))) - 3.01) < 0.5, "sine crest"
assert max(mid(col(r, "width"))) < 1e-3 and min(mid(col(r, "corr"))) > 0.999, "identical channels: width 0, corr 1"
print("sine ok")

# 2. heavily driven + limited tone (distorted-style material): ranges must hold
call("new_sound", {"duration": 4, "sample_rate": RATE, "channels": 2, "name": "driven"})
call("edit", {"id": "s2", "ops": [{"op": "tone", "at": 0, "duration": 3.99, "freq": 110, "gain_db": 0},
                                   {"op": "tone", "at": 0, "duration": 3.99, "freq": 330, "gain_db": 0},
                                   {"op": "gain", "db": 24}, {"op": "limiter", "ceiling_db": -1}]})
r = frames("s2")
common_ranges(r)
print("driven+limited ok (crest mean %.1f dB)" % avg(col(r, "crest_db")))

# 3. 120 BPM click train, forced into 100-140 BPM: beat_phase ~0 at clicks, strictly rising between beats
call("new_sound", {"duration": 12, "sample_rate": RATE, "channels": 2, "name": "clicks"})
clicks = [0.25 + 0.5 * i for i in range(23)]
call("edit", {"id": "s3", "ops": [{"op": "tone", "at": t, "duration": 0.02, "freq": 1500, "gain_db": -3} for t in clicks]})
r = frames("s3", tempo_min=100, tempo_max=140)
common_ranges(r)
idx = [int(x["beat_index"]) for x in r]
ph = [float(x["beat_phase"]) for x in r]
assert all(0 <= x < 1 for x in ph), "phase outside [0,1)"
for (i0, p0), (i1, p1) in zip(zip(idx, ph), zip(idx[1:], ph[1:])):
    assert (i1 == i0 and p1 > p0) or i1 == i0 + 1, "phase must rise strictly within a beat"
off = []
for t in clicks[2:-2]:
    f = round(t * FPS)
    pp = ph[f]
    off.append(min(pp, 1 - pp))
assert max(off) < 0.13, "phase at clicks should be ~0 (circular), got %s" % max(off)
assert max(col(r, "crest_db")) > 12, "clicks should have a high crest factor"
print("click train ok (max circular phase offset at clicks %.3f)" % max(off))

# 4. silence (stereo) and mono sine: defined values
call("new_sound", {"duration": 3, "sample_rate": RATE, "channels": 2, "name": "silent"})
r = frames("s4")
common_ranges(r)
assert max(col(r, "level")) == 0 and all(float(x["corr"]) == 1 for x in r) and max(col(r, "width")) == 0
assert max(col(r, "zcr")) == 0 and max(col(r, "centroid_hz")) == 0 and max(col(r, "crest_db")) == 0
print("silence ok")

call("new_sound", {"duration": 3, "sample_rate": RATE, "channels": 1, "name": "mono"})
call("edit", {"id": "s5", "ops": [{"op": "tone", "at": 0, "duration": 2.99, "freq": 440, "gain_db": -6}]})
r = frames("s5")
common_ranges(r)
assert max(col(r, "width")) == 0 and min(col(r, "corr")) == 1, "mono: width 0, corr 1"
print("mono ok")

p.stdin.close()
print("synth_av: all checks passed")
