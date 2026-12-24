// Deterministic, self-contained fixture pages (~100 KB, no subresources and
// no scripts) so both browsers do exactly the same network work.

import http from "node:http";

const words =
  "feather light fast browser page signature agent render parse tree node script style layout paint network cache".split(" ");

function sentence(seed, n) {
  let out = [];
  for (let i = 0; i < n; i++) out.push(words[(seed * 31 + i * 7) % words.length]);
  return out.join(" ");
}

export function page(id) {
  const nav = Array.from({ length: 30 }, (_, i) => `<a href="/page/${(id + i) % 1000}">Link ${i}</a>`).join("");
  const paras = Array.from({ length: 60 }, (_, i) => `<p>${sentence(id + i, 40)}.</p>`).join("\n");
  const rows = Array.from(
    { length: 80 },
    (_, i) => `<tr><td>${i}</td><td>${sentence(id * i, 4)}</td><td>${(id * 13 + i) % 997}</td></tr>`,
  ).join("");
  const items = Array.from(
    { length: 80 },
    (_, i) =>
      `<li class="item"><a href="/p/${id}-${i}">${sentence(i, 3)}</a><span class="price">$${(i * 7) % 300}.99</span></li>`,
  ).join("");
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Fixture ${id}</title>
<style>body{font-family:sans-serif;max-width:60em;margin:auto}nav a{margin-right:8px}.price{color:green}</style>
</head><body><header><nav role="navigation">${nav}</nav></header>
<main id="content"><h1>Fixture page ${id}</h1><article>${paras}</article>
<table><thead><tr><th>#</th><th>Name</th><th>Value</th></tr></thead><tbody>${rows}</tbody></table>
<ul id="items">${items}</ul></main><footer>Headless Chicken benchmark fixture</footer></body></html>`;
}

// The same list as `page()`, but rendered by JavaScript from embedded data,
// like a hydrated single-page app. Nothing useful is in the HTML itself.
export function spa(id) {
  const items = Array.from({ length: 80 }, (_, i) => [sentence(i, 3), `/p/${id}-${i}`, `$${(i * 7) % 300}.99`]);
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Loading</title></head>
<body><div id="root"></div><script>
const data = ${JSON.stringify({ id, items })};
const root = document.getElementById("root");
const h1 = document.createElement("h1");
h1.textContent = "Rendered page " + data.id;
root.appendChild(h1);
const ul = document.createElement("ul");
ul.id = "items";
for (const [name, href, price] of data.items) {
  const li = document.createElement("li");
  li.className = "item";
  const a = document.createElement("a");
  a.href = href;
  a.textContent = name;
  const span = document.createElement("span");
  span.className = "price";
  span.textContent = price;
  li.append(a, span);
  ul.appendChild(li);
}
root.appendChild(ul);
document.title = "Rendered " + data.id;
</script></body></html>`;
}

export function startServer() {
  const cache = new Map();
  const server = http.createServer((req, res) => {
    const m = /^\/(page|spa)\/(\d+)$/.exec(req.url ?? "");
    if (!m) {
      res.writeHead(404).end();
      return;
    }
    const key = req.url;
    if (!cache.has(key)) cache.set(key, Buffer.from(m[1] === "spa" ? spa(Number(m[2])) : page(Number(m[2]))));
    const body = cache.get(key);
    res.writeHead(200, { "content-type": "text/html; charset=utf-8", "content-length": body.length });
    res.end(body);
  });
  server.keepAliveTimeout = 60_000;
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      resolve({ server, base: `http://127.0.0.1:${port}` });
    });
  });
}
