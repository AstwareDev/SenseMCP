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
        if c["type"] == "text": print(c["text"][:3000])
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
p.stdin.close()
