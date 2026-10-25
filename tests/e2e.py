import json, subprocess, sys, base64, os
exe = sys.argv[1]
p = subprocess.Popen([exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, bufsize=1)
n = 0
def rpc(method, params=None, notify=False):
    global n
    msg = {"jsonrpc": "2.0", "method": method}
    if params is not None: msg["params"] = params
    if not notify:
        n += 1; msg["id"] = n
    p.stdin.write(json.dumps(msg) + "\n"); p.stdin.flush()
    if notify: return None
    while True:
        line = p.stdout.readline()
        if not line: raise SystemExit("server closed: " + p.stderr.read())
        r = json.loads(line)
        if r.get("id") == n: return r
def call(name, args):
    r = rpc("tools/call", {"name": name, "arguments": args})
    if "error" in r: print(name, "PROTOCOL ERROR", r["error"]); return None
    res = r["result"]
    out = []
    for c in res["content"]:
        if c["type"] == "text": out.append(c["text"])
        elif c["type"] == "image":
            fn = os.environ.get("IMG", "view.png")
            open(fn, "wb").write(base64.b64decode(c["data"])); out.append("[image -> %s, %d bytes]" % (fn, len(c["data"])*3//4))
    print("==", name, "(error)" if res.get("isError") else "", "\n" + "\n".join(out))
    return res
init = rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})
print("init ok:", init.get("result", init).get("serverInfo") if "result" in init else init)
rpc("notifications/initialized", notify=True)
tools = rpc("tools/list")["result"]["tools"]
print("tools:", [t["name"] for t in tools])
call("new_sound", {"duration": 6, "sample_rate": 44100, "channels": 2})
# 120 BPM kick-ish pings (0.5s apart) + a low tone bed in the middle
ops = [{"op": "tone", "at": 0.5 * i + 0.25, "duration": 0.08, "freq": 880 if i % 2 else 220, "gain_db": -3} for i in range(11)]
ops.append({"op": "tone", "at": 4.0, "duration": 1.5, "freq": 60, "gain_db": -12})
call("edit", {"id": "s1", "ops": ops})
call("analyze", {"id": "s1", "fps": 30})
os.environ["IMG"] = "both.png"
call("view", {"id": "s1", "markers": [0.25, 0.75]})
os.environ["IMG"] = "zoom.png"
call("view", {"id": "s1", "kind": "waveform", "start": 0.2, "end": 0.4, "width": 800})
call("edit", {"id": "s1", "ops": [{"op": "cut", "start": 1.0, "end": 2.0}, {"op": "fade_out", "duration": 0.5}, {"op": "normalize_peak", "target_db": -1}]})
call("history", {"id": "s1"})
call("history", {"id": "s1", "action": "undo"})
call("export", {"id": "s1", "path": os.path.abspath("out_test.wav"), "overwrite": True})
call("export_data", {"id": "s1", "path": os.path.abspath("out_test.json"), "fps": 30, "overwrite": True})
call("open", {"path": os.path.abspath("out_test.wav")})
call("edit", {"id": "s1", "ops": [{"op": "trim", "start": 5, "end": 99}]})  # must be an error now (past end)
call("edit", {"id": "s1", "ops": [{"op": "trim", "start": 5, "end": 6}]})
call("edit", {"id": "s2", "ops": [{"op": "trim", "start": "onset:0", "end": "snap:5.9"}]})  # time specs
tl = rpc("tools/list", {})["result"]["tools"]
sch = json.dumps([t for t in tl if t["name"] == "edit"][0]["inputSchema"])
print("== edit schema allows string times:", '["number","string"]' in sch.replace(" ", "") or '"string"' in sch)
call("edit", {"id": "s1", "ops": [{"op": "duck", "other": "s2", "depth_db": 9, "at": "0.5"}]})  # sidechain duck
call("cue_sheet", {"id": "s2", "fps": 30})
call("analyze", {"id": "s2", "include": ["tracks", "tempo"], "max_items": 3, "tempo_min": 50, "tempo_max": 90})
call("edit", {"id": "s1", "ops": [{"op": "filter", "kind": "peak", "freq": 1000, "q": 1.5, "gain_db": 4}]})
call("edit", {"id": "s1", "ops": [{"op": "compressor", "threshold_db": -20, "ratio": 3}, {"op": "gate", "threshold_db": -60}, {"op": "limiter"}]})
call("edit", {"id": "s2", "ops": [{"op": "resample", "rate": 48000}]})
call("edit", {"id": "s2", "ops": [{"op": "noise_reduce", "noise_start": 0, "noise_end": 0.5}]})
call("export", {"id": "s1", "path": os.path.abspath("out_test.mp3")})  # needs ffmpeg: clear error if absent
open("out_test.xyz", "wb").write(b"not audio")
call("open", {"path": os.path.abspath("out_test.xyz")})  # unknown format: native fails, ffmpeg fallback reports clearly
call("info", {})  # list mode carries the per-process session note
call("edit", {"id": "s2", "ops": [{"op": "time_stretch", "factor": 1.2}, {"op": "pitch_shift", "semitones": 3}]})
call("export", {"id": "s2", "path": os.path.abspath("out_test.flac"), "bits": 16, "overwrite": True})
call("view", {"id": "nope"})
p.stdin.close()
