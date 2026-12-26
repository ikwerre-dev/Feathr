// Local fixture server. Usage: node server.mjs PORT
import http from "node:http"; import fs from "node:fs"; import path from "node:path"; import zlib from "node:zlib";
import { page, spa } from "../fixtures.mjs";
const dir = path.dirname(new URL(import.meta.url).pathname);
const v = f => fs.readFileSync(path.join(dir, "vendor", f));
const H = (t, b, h = "") => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${t}</title>${h}</head><body>${b}</body></html>`;
const rows = Array.from({ length: 300 }, (_, i) => ({ id: i, name: `Product ${i}`, price: (i * 37) % 500, tags: ["a", "b", "c"].slice(0, 1 + i % 3) }));
const small = id => H(`Small ${id}`, `<h1>Small page ${id}</h1><p class="item">Hello from a small static page.</p><p><a href="/small/${id + 1}">Next</a></p><p>END-MARK</p>`);
const large = id => H(`Large ${id}`, `<h1>Large page ${id}</h1><table>${Array.from({ length: 12000 }, (_, i) => `<tr class="row"><td>${i}</td><td><a href="/r/${id}-${i}">Record number ${i} of page ${id}</a></td><td><span class="price">$${(i * 7) % 300}.99</span></td><td>Some descriptive text for this row, item ${i}</td></tr>`).join("\n")}</table><p>END-MARK</p>`);
const react = id => H("Loading", `<div id="root"></div><script src="/v/react.production.min.js"></script><script src="/v/react-dom.production.min.js"></script><script>
const e=React.createElement;function Row({r}){return e("li",{className:"item"},e("b",null,r.name),e("span",{className:"price"},"$"+r.price),r.tags.map(t=>e("i",{key:t},t)))}
function App(){const [rows,set]=React.useState(null);React.useEffect(()=>{fetch("/api/rows?p=${id}").then(r=>r.json()).then(set)},[]);
React.useEffect(()=>{if(rows)document.title="React ready ${id}"},[rows]);
return e("main",null,e("h1",null,"React app ${id}"),rows?e("ul",null,rows.map(r=>e(Row,{key:r.id,r}))):e("p",null,"Loading..."),rows&&e("p",null,"END-MARK"))}
ReactDOM.createRoot(document.getElementById("root")).render(e(App));</script>`);
const heavy = id => H("Loading", `<h1>Heavy ${id}</h1><div id="o"></div><script>
function fib(n){return n<2?n:fib(n-1)+fib(n-2)}
let s=${id}+1;const rnd=()=>(s=(s*16807)%2147483647)/2147483647;
const a=Array.from({length:60000},rnd).sort((x,y)=>x-y);
const m=new Map();for(let i=0;i<60000;i++){const k="k"+(i%5000);m.set(k,(m.get(k)||0)+i)}
const big=JSON.stringify([...m]);const back=JSON.parse(big);
let t="";for(let i=0;i<20000;i++)t+=String.fromCharCode(97+i%26);const cnt=(t.match(/abc/g)||[]).length;
let sieve=new Uint8Array(400000),pr=0;for(let i=2;i<400000;i++){if(!sieve[i]){pr++;for(let j=i*2;j<400000;j+=i)sieve[j]=1}}
const o=document.getElementById("o");for(let i=0;i<2000;i++){const d=document.createElement("div");d.className="item";d.textContent="node "+i+" "+back[i][0];o.appendChild(d)}
for(const d of document.querySelectorAll(".item"))if(d.textContent.endsWith("0"))d.setAttribute("data-z","1");
const p=document.createElement("p");p.id="ans";p.textContent=["fib",fib(25),"primes",pr,"cnt",cnt,"z",document.querySelectorAll("[data-z]").length,"sorted",a[0]<=a[1]].join(" ");document.body.appendChild(p);
const q=document.createElement("p");q.textContent="END-MARK";document.body.appendChild(q);document.title="Heavy ready ${id}";</script>`);
const timer = id => H("Loading", `<h1>Timer ${id}</h1><div id="o">waiting</div><script>setTimeout(()=>{document.getElementById("o").innerHTML='<p class="item">late</p><p>END-MARK</p>';document.title="Timer ready ${id}"},1000)</script>`);
const styled = id => H(`Styled ${id}`, `<header><h1>Styled ${id}</h1><nav><a>Home</a><a>Shop</a><a>About</a></nav></header><section class="hero"><h2>Big headline</h2><p>Gradient, shadow and rounded corners.</p><button>Buy now</button></section><section class="grid">${Array.from({ length: 24 }, (_, i) => `<article class="item"><img src="/img.svg?${i}" width="64" height="64"><h3>Card ${i}</h3><p>Some card text that wraps onto a few lines.</p><b>$${i * 3}.99</b></article>`).join("")}</section><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table><p>END-MARK</p>`, `<link rel="stylesheet" href="/s.css">`);
const css = `:root{--c:#c0392b}*{box-sizing:border-box}body{margin:0;font-family:Helvetica,Arial,sans-serif;color:#222}header{display:flex;justify-content:space-between;align-items:center;padding:16px 32px;background:#222;color:#fff}nav a{margin-left:20px}.hero{padding:60px 32px;background:linear-gradient(90deg,var(--c),#8e44ad);color:#fff;text-align:center}.hero button{padding:12px 28px;border:0;border-radius:24px;background:#fff;color:var(--c);font-size:16px;box-shadow:0 4px 12px rgba(0,0,0,.4)}.grid{display:grid;grid-template-columns:repeat(4,1fr);gap:20px;padding:32px}.grid article{border:1px solid #ddd;border-radius:8px;padding:16px;box-shadow:0 1px 4px rgba(0,0,0,.15)}table{border-collapse:collapse;margin:32px}td,th{border:1px solid #888;padding:8px 24px}`;
const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="12" fill="#3498db"/><circle cx="32" cy="32" r="18" fill="#f1c40f"/></svg>`;
const kinds = { small, page, large, spa, react, heavy, timer, styled };
const cache = new Map();
const html = "text/html; charset=utf-8", js = "text/javascript; charset=utf-8";
const srv = http.createServer((q, r) => {
  const u = q.url.split("?")[0]; let hit = cache.get(u);
  if (!hit) {
    const m = /^\/(\w+)\/(\d+)$/.exec(u);
    if (m && kinds[m[1]]) hit = [html, Buffer.from(kinds[m[1]](+m[2]))];
    else if (u.startsWith("/v/") && /^[\w.-]+$/.test(u.slice(3))) { try { hit = [js, v(u.slice(3))]; } catch {} }
    else if (u === "/api/rows") hit = ["application/json", Buffer.from(JSON.stringify(rows))];
    else if (u === "/s.css") hit = ["text/css", Buffer.from(css)];
    else if (u === "/img.svg") hit = ["image/svg+xml", Buffer.from(svg)];
    else if (/^\/probe[\w-]*\.(html|js|json)$/.test(u)) { try { hit = [u.endsWith("html") ? html : u.endsWith("json") ? "application/json" : js, fs.readFileSync(path.join(dir, "probe", u.slice(1)))]; } catch {} }
    if (!hit) { r.writeHead(404).end("no"); return; }
    if (m) cache.set(u, hit);
  }
  r.writeHead(200, { "content-type": hit[0], "content-length": hit[1].length }); r.end(hit[1]);
});
srv.keepAliveTimeout = 60000;
srv.listen(+process.argv[2] || 8765, "127.0.0.1", () => console.log("ready"));
