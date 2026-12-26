"""Many pages in one command, same parallelism. python3 batch.py NAME [kind:N:j ...]"""
from lib import *
res = {"quiet_start": wait_quiet()}; print("quiet", res["quiet_start"])
MARK = dict(page=b"Fixture page", spa=b"Rendered", react=b"Product 299", heavy=b"primes 33860"); f0 = 5000
CELLS = sys.argv[2:] or ["page:200:1", "page:200:10", "page:200:64", "spa:200:10", "spa:200:64", "react:60:1", "react:60:10", "heavy:30:10"]
for cell in CELLS:
    kind, N, j = cell.split(":"); N = int(N)
    for j in (int(j),):
        q0 = wait_quiet()
        data = {"hc": [], "bb": []}
        for i in range(7):
            urls = [f"{BASE}/{kind}/{f0 + k}" for k in range(N)]; f0 += N
            open(S + "/urls.txt", "w").write("\n".join(urls) + "\n")
            c = [("hc", [HC, "batch", S + "/urls.txt", "-j", str(j), "--text"]), ("bb", [BB, "text", "-j", str(j), *urls])]
            for t, cmd in (c if i % 2 else c[::-1]):
                r = run(cmd, sample=i >= 5)              # rounds 0-4 timed (0 = warm-up), 5-6 memory only
                r["good"] = sum(MARK[kind] in l for l in r.pop("out").split(b"\n"))
                if i: data[t].append({k: r[k] for k in ("wall", "cpu", "foot", "rss", "procs", "good", "code")} | {"mem": i >= 5})
        q1 = idle(); clean = q0["quiet"] and q1 >= 65; print("clean" if clean else "DISTURBED", q0["idle"], q1)
        for t, d in data.items():
            tm = [x for x in d if not x["mem"]]; mm = [x for x in d if x["mem"]]
            row = dict(pages_s=N / st.median(x["wall"] for x in tm) * 1000, wall=summ(tm, "wall"), cpu_page=st.median(x["cpu"] for x in tm) / N, foot=st.median(x["foot"] for x in mm), rss=st.median(x["rss"] for x in mm), procs=max(x["procs"] for x in mm), wrong=sum(N - x["good"] for x in d), pages=N * len(d), clean=clean, raw=d)
            res[f"{kind}:j{j}:{t}"] = row
            print(f"{kind} x{N} j{j} {t}: {row['pages_s']:.0f} pages/s [{row['wall']['min']:.0f}-{row['wall']['max']:.0f} ms] cpu/page {row['cpu_page']:.2f} foot {row['foot']:.0f} rss(largest) {row['rss']:.0f} procs {row['procs']} wrong {row['wrong']}/{row['pages']}", flush=True)
res["quiet_end"] = dict(idle=idle(), load=os.getloadavg()[0]); print(res["quiet_end"]); save(sys.argv[1], res)
