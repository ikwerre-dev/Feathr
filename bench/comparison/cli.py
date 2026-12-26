"""One process per page, tools alternating. Usage: python3 cli.py NAME RUNS task:kind [task:kind ...]"""
import sys, itertools
from lib import *
name, runs, cells = sys.argv[1], int(sys.argv[2]), [c.split(":") for c in sys.argv[3:]]
MARK = dict(small="Hello from a small", page="Fixture page", large="Record number 11999", spa="Rendered", react="Product 299", vue="Product 299", jquery="Product 299", heavy="primes 33860", timer="late", styled="Card 23")
def ok(task, kind, r, i, tool):
    if r["code"]: return False
    if task in ("shot", "full"):
        b = open(S + ("/hc" if tool == "hc" else "/bb") + ("f" if task == "full" else "") + ".png", "rb").read(); return len(b) > 1000 and b[1:4] == b"PNG"
    if task == "eval": return str(i).encode() in r["out"]
    return MARK[kind].encode() in r["out"]
res = {"quiet_start": wait_quiet()}; print("quiet", res["quiet_start"])
for task, kind in cells:
    data = {"hc": [], "bb": []}; mem = {"hc": [], "bb": []}
    for i in range(-1, runs):                      # run -1 only warms the OS file cache
        pair = list(zip(("hc", "bb"), cmds(task, f"{BASE}/{kind}/{i + 2}")))
        for tool, c in (pair if i % 2 else pair[::-1]):
            r = run(c); good = ok(task, kind, r, i + 2, tool)
            if i >= 0: data[tool].append({k: r[k] for k in ("wall", "cpu", "instr", "code")} | {"ok": good, "bytes": len(r["out"])})
    for i in range(5):
        for tool, c in zip(("hc", "bb"), cmds(task, f"{BASE}/{kind}/{i + 500}")):
            r = run(c, sample=True); mem[tool].append({k: r[k] for k in ("foot", "rss", "procs")})
    row = {t: dict(wall=summ(data[t], "wall"), cpu=summ(data[t], "cpu"), foot=summ(mem[t], "foot"), rss=summ(mem[t], "rss"), procs=max(m["procs"] for m in mem[t]), failed=sum(not d["ok"] for d in data[t]), runs=runs, raw=data[t]) for t in data}
    res[f"{task}:{kind}"] = row
    f = lambda t: "%s %6.1f ms [%5.1f-%5.1f] cpu %6.1f  foot %5.1f rss %5.1f MB p%d fail %d" % (t, row[t]["wall"]["median"], row[t]["wall"]["p25"], row[t]["wall"]["p75"], row[t]["cpu"]["median"], row[t]["foot"]["median"], row[t]["rss"]["median"], row[t]["procs"], row[t]["failed"])
    print(f"{task}:{kind:7}", f("hc"), "|", f("bb"), flush=True)
res["quiet_end"] = dict(idle=idle(), load=os.getloadavg()[0]); print("end", res["quiet_end"]); save(name, res)
