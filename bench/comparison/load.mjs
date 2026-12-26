// Closed-loop HTTP client. node load.mjs PORT hc|bb KIND CLIENTS REQUESTS FIRSTID [repeat]
import http from "node:http";
const [port, tool, kind, C, N, first, repeat] = process.argv.slice(2); const agent = new http.Agent({ keepAlive: true, maxSockets: +C });
const MARK = { page: "Fixture page", spa: "Rendered", react: "Product 299", heavy: "primes 33860", small: "Hello from a small" };
const url = i => `http://127.0.0.1:8765/${kind}/${repeat ? first : +first + i}`;
const one = i => new Promise(res => { const t = performance.now();
  const body = JSON.stringify(tool === "hc" ? { url: url(i), text: true } : { url: url(i) });
  const r = http.request({ port, host: "127.0.0.1", method: "POST", agent, path: tool === "hc" ? "/v1/open" : "/v1/text", headers: { "content-type": "application/json", "content-length": Buffer.byteLength(body) } }, x => { const c = []; x.on("data", d => c.push(d)); x.on("end", () => { const s = Buffer.concat(c).toString(); res({ ms: performance.now() - t, ok: x.statusCode === 200 && s.includes(MARK[kind]) }); }); });
  r.on("error", () => res({ ms: performance.now() - t, ok: false })); r.end(body); });
let next = 0; const out = []; const t0 = performance.now();
await Promise.all(Array.from({ length: +C }, async () => { while (next < +N) out.push(await one(next++)); }));
const total = performance.now() - t0, s = out.map(o => o.ms).sort((a, b) => a - b), p = x => s[Math.min(s.length - 1, Math.floor(s.length * x))];
console.log(JSON.stringify({ total, rps: out.length / total * 1000, p50: p(.5), p25: p(.25), p75: p(.75), p95: p(.95), failed: out.filter(o => !o.ok).length })); process.exit(0);
