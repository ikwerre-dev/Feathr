"""Shared measuring helpers (macOS). CPU and peak memory come from the kernel, for the whole process tree."""
import ctypes, os, tempfile, subprocess, time, threading, json, statistics as st, re, sys
S = os.environ["BENCH_BIN"]
HC = S + "/hc/headless-chicken"; BB = S + "/blood/rel/blood-browser-macos-arm64"
BASE = "http://127.0.0.1:8765"; HERE = os.path.dirname(os.path.abspath(__file__))
os.environ["XDG_CACHE_HOME"] = S + "/blood/cache"
lib = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
class RU(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(n, ctypes.c_uint64) for n in
      "user system idle_wk int_wk pageins wired rss footprint start exit cuser csystem cidle cint cpageins celapsed dread dwrite q0 q1 q2 q3 q4 q5 q6 billed serviced lwrites maxfoot instr cycles energy senergy intmax runnable".split()]
class TB(ctypes.Structure): _fields_ = [("n", ctypes.c_uint32), ("d", ctypes.c_uint32)]
tb = TB(); ctypes.CDLL(None).mach_timebase_info(ctypes.byref(tb)); TICK = tb.n / tb.d / 1e6  # ms
def ru(pid):
    r = RU()
    return r if lib.proc_pid_rusage(pid, 4, ctypes.byref(r)) == 0 else None
def kids(pid):
    buf = (ctypes.c_int * 512)(); n = lib.proc_listchildpids(pid, buf, ctypes.sizeof(buf))
    return [p for p in buf[:max(0, n)] if p > 0]
def tree(pid):
    out, todo = [], [pid]
    while todo:
        p = todo.pop(); out.append(p); todo += kids(p)
    return out
def run(cmd, sample=False, timeout=60, out=None):
    """Runs cmd. Returns wall ms, CPU ms (tree), peak footprint MB (sum over tree), exit code, stdout bytes."""
    path = out or f"{tempfile.gettempdir()}/bench-{os.getpid()}.out"
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f, open(path + ".err", "wb") as ef:
        t = time.perf_counter()
        p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=f, stderr=ef)
        peak, seen, stop = {}, set(), False
        if sample:
            def loop():
                while not stop:
                    for q in tree(p.pid):
                        seen.add(q); r = ru(q)
                        if r: peak[q] = max(peak.get(q, 0), r.maxfoot)
                    time.sleep(0.0005)
            th = threading.Thread(target=loop, daemon=True); th.start()
        killer = threading.Timer(timeout, p.kill); killer.start()
        os.waitid(os.P_PID, p.pid, os.WEXITED | os.WNOWAIT)
        wall = (time.perf_counter() - t) * 1000
        killer.cancel(); r = ru(p.pid)
        if r: peak[p.pid] = max(peak.get(p.pid, 0), r.maxfoot)
        stop = True
        if sample: th.join()
        _, status, u = os.wait4(p.pid, 0); p.returncode = os.waitstatus_to_exitcode(status)
    return dict(wall=wall, cpu=(u.ru_utime + u.ru_stime) * 1000, foot=sum(peak.values()) / 1048576, rss=u.ru_maxrss / 1048576,
                procs=max(1, len(seen)), code=p.returncode, instr=(r.instr if r else 0), out=open(path, "rb").read(), err=open(path + ".err", "rb").read()[:300].decode("utf8", "replace"))
def idle():
    o = subprocess.run(["top", "-l", "2", "-n", "0", "-s", "1"], capture_output=True, text=True).stdout
    return float(re.findall(r"([\d.]+)% idle", o)[-1])
def wait_quiet(need=80, limit=float(os.environ.get("QUIET_WAIT", 45))):
    """Waits for the machine to be mostly idle. Returns the idle % seen and whether it was quiet enough."""
    t = time.time()
    while True:
        i = idle()
        if i >= need or time.time() - t > limit: return dict(idle=i, quiet=i >= need, load=os.getloadavg()[0])
        time.sleep(2)
def q(xs, p):
    s = sorted(xs); k = (len(s) - 1) * p; a = int(k); b = min(a + 1, len(s) - 1); return s[a] + (s[b] - s[a]) * (k - a)
def summ(rs, k): xs = [r[k] for r in rs]; return dict(median=st.median(xs), p25=q(xs, .25), p75=q(xs, .75), min=min(xs), max=max(xs))
def save(name, data):
    with open(f"{HERE}/results/{name}.json", "w") as f: json.dump(data, f, indent=1)
def cmds(task, url):
    ev = lambda s: json.dumps([{"action": "eval", "script": s}])
    return {
      "text": ([HC, "open", url, "--text", "--compact"], [BB, "text", url]),
      "html": ([HC, "run", url, ev("document.documentElement.outerHTML"), "--compact"], [BB, "html", url]),
      "eval": ([HC, "run", url, ev("document.title"), "--compact"], [BB, "eval", url, "--script", "document.title"]),
      "shot": ([HC, "screenshot", url, "-o", S + "/hc.png", "--width", "1280", "--height", "800"], [BB, "screenshot", url, "-o", S + "/bb.png", "--viewport", "1280x800"]),
      "full": ([HC, "screenshot", url, "-o", S + "/hcf.png", "--width", "1280", "--height", "800", "--full-page"], [BB, "screenshot", url, "-o", S + "/bbf.png", "--viewport", "1280x800", "--full-page"]),
    }[task]
