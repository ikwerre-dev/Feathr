"""Server mode: start-up, idle memory, latency, throughput, CPU per page, memory under load. python3 serve.py NAME [kind:clients:N ...]"""
import sys, urllib.request
from lib import *
def start(tool, port):
    c = [HC, "serve", "--addr", f"127.0.0.1:{port}"] if tool == "hc" else [BB, "serve", "--port", str(port)]
    t = time.perf_counter(); p = subprocess.Popen(c, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    while True:
        try: urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=1).read(); return p, (time.perf_counter() - t) * 1000
        except Exception: time.sleep(0.001)
def mem(p): rs = [ru(x) for x in tree(p.pid)]; return dict(foot=sum(r.footprint for r in rs if r) / 1048576, peak=sum(r.maxfoot for r in rs if r) / 1048576, rss=sum(r.rss for r in rs if r) / 1048576, procs=len(rs))
def cpu(p): return sum(r.user + r.system for r in map(ru, tree(p.pid)) if r) * TICK
def load(port, tool, *a): return json.loads(subprocess.run(["node", HERE + "/load.mjs", str(port), tool, *map(str, a)], capture_output=True, text=True, timeout=100).stdout)
res = {"quiet_start": wait_quiet()}; print("quiet", res["quiet_start"]); ps = {}
for tool, port in (("hc", 9311), ("bb", 9312)):
    p, ms = start(tool, port); time.sleep(1.5); ps[tool] = (p, port); res[tool] = {"ready_ms": ms, "idle": mem(p), "cells": {}}
nid = 1000
CELLS = sys.argv[2:] or ["page:1:200", "spa:1:200", "react:1:100", "heavy:1:20", "page:16:600", "spa:16:600", "react:16:200", "heavy:16:40"]
for cell in CELLS:
    kind, C, N = cell.split(":"); C, N = int(C), int(N); q0 = wait_quiet()
    rounds = {"hc": [], "bb": []}
    for rnd in range(4):
        for tool in (("hc", "bb") if rnd % 2 else ("bb", "hc")):
            p, port = ps[tool]; c0 = cpu(p); r = load(port, tool, kind, C, N, nid); r["cpu_per_page"] = (cpu(p) - c0) / N; r["mem"] = mem(p); nid += N
            if rnd: rounds[tool].append(r)          # round 0 is a warm-up
    q1 = idle(); clean = q0["quiet"] and q1 >= 65; print("clean" if clean else "DISTURBED", q0["idle"], q1)
    for t in rounds:
        g = lambda k: st.median(x[k] for x in rounds[t]); res[t]["cells"][f"{kind}:c{C}"] = dict(rps=g("rps"), p50=g("p50"), p95=g("p95"), cpu=g("cpu_per_page"), failed=sum(x["failed"] for x in rounds[t]), of=N * 3, clean=clean, mem=rounds[t][-1]["mem"], raw=rounds[t])
        x = res[t]["cells"][f"{kind}:c{C}"]; print(f"{kind}:c{C} {t} {x['rps']:.0f}/s p50 {x['p50']:.1f} p95 {x['p95']:.1f} cpu/page {x['cpu']:.1f} fail {x['failed']}/{x['of']} foot {x['mem']['foot']:.0f} rss {x['mem']['rss']:.0f}", flush=True)
time.sleep(3)
for t, (p, _) in ps.items(): res[t]["after"] = mem(p); print(t, "ready %.0f ms" % res[t]["ready_ms"], "idle", res[t]["idle"], "after", res[t]["after"]); p.terminate(); p.wait()
res["quiet_end"] = dict(idle=idle(), load=os.getloadavg()[0]); print(res["quiet_end"]); save(sys.argv[1], res)
