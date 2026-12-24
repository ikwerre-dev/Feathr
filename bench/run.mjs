// Headless Chicken vs Lightpanda vs headless Chromium on identical local fixture pages.
//
//   node run.mjs [--runs 15] [--pages 500] [--concurrency 32]
//
// Two page kinds, each measured two ways:
//   static  ~100 KB server-rendered HTML (no scripts)
//   js      the same list rendered by an inline script (like a hydrated SPA)
//
//   cold start  launch, load one page, extract, exit (fresh process per run)
//   throughput  load N pages, extract the item list
//
// All browsers fetch the same bytes from the same local server and every
// result is checked (80 rendered items per page) before it is counted.

import { chmodSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Browser, computeExecutablePath, detectBrowserPlatform, install, resolveBuildId } from "@puppeteer/browsers";
import puppeteer from "puppeteer-core";
import { startServer } from "./fixtures.mjs";
import { mb, median, peakSampler, timeProcess } from "./measure.mjs";

// Lightpanda phones home by default; that network call adds ~400 ms per run
// and is not part of browsing.
process.env.LIGHTPANDA_DISABLE_TELEMETRY = "true";

const here = path.dirname(fileURLToPath(import.meta.url));
const arg = (name, fallback) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? Number(process.argv[i + 1]) : fallback;
};
const RUNS = arg("runs", 15);
const PAGES = arg("pages", 500);
const CONCURRENCY = arg("concurrency", 32);
const HEADLESS_CHICKEN = path.resolve(here, "../target/release/headless-chicken");
const KINDS = {
  static: { path: "page", marker: (id) => `Fixture page ${id}` },
  js: { path: "spa", marker: (id) => `Rendered page ${id}` },
};
const ITEM_RE = /class="item"/g;

// ---------------------------------------------------------------- browsers

async function chromium() {
  const cacheDir = path.join(here, ".browsers");
  const platform = detectBrowserPlatform();
  const buildId = await resolveBuildId(Browser.CHROMEHEADLESSSHELL, platform, "stable");
  const opts = { browser: Browser.CHROMEHEADLESSSHELL, buildId, cacheDir, platform };
  await install(opts);
  return { executable: computeExecutablePath(opts), buildId };
}

const LIGHTPANDA_ASSETS = {
  "darwin-arm64": "lightpanda-aarch64-macos",
  "darwin-x64": "lightpanda-x86_64-macos",
  "linux-arm64": "lightpanda-aarch64-linux",
  "linux-x64": "lightpanda-x86_64-linux",
};

async function lightpanda() {
  const asset = LIGHTPANDA_ASSETS[`${process.platform}-${process.arch}`];
  if (!asset) return null;
  const dir = path.join(here, ".browsers", "lightpanda");
  const bin = path.join(dir, "lightpanda");
  if (!existsSync(bin)) {
    mkdirSync(dir, { recursive: true });
    const res = await fetch(`https://github.com/lightpanda-io/browser/releases/download/nightly/${asset}`);
    if (!res.ok) throw new Error(`downloading Lightpanda: HTTP ${res.status}`);
    writeFileSync(bin, Buffer.from(await res.arrayBuffer()));
    chmodSync(bin, 0o755);
  }
  const v = await timeProcess(bin, ["version"]);
  return { bin, version: v.stdout.trim() };
}

const CHROME_FLAGS = [
  "--headless",
  "--disable-gpu",
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-extensions",
  "--disable-background-networking",
  "--disable-component-update",
  "--mute-audio",
];

// -------------------------------------------------------------- cold start

async function coldStart(base, kind, chrome, lp) {
  const { path: p, marker } = KINDS[kind];
  const url = `${base}/${p}/1`;
  const check = (name, r, items = (r.stdout.match(ITEM_RE) ?? []).length) => {
    if (r.code !== 0 || !r.stdout.includes(marker(1)) || items < 80) {
      throw new Error(`${name} (${kind}) produced wrong output: ${r.stderr.slice(-400)}`);
    }
  };
  const runs = { headlessChicken: [], lightpanda: [], chromium: [] };
  await timeProcess(HEADLESS_CHICKEN, ["open", url, "--compact"]); // warm the OS file cache
  for (let i = 0; i < RUNS; i++) {
    const f = await timeProcess(HEADLESS_CHICKEN, ["open", url, "-s", "h1", "-s", "li.item", "--compact"]);
    let headlessChickenItems = 0;
    try {
      headlessChickenItems = JSON.parse(f.stdout).matches["li.item"].length;
    } catch {}
    check("headless-chicken", f, headlessChickenItems);
    runs.headlessChicken.push(f);

    if (lp) {
      const l = await timeProcess(lp.bin, ["fetch", "--dump", "html", url]);
      check("lightpanda", l);
      runs.lightpanda.push(l);
    }

    const profile = mkdtempSync(path.join(os.tmpdir(), "headless-chicken-bench-"));
    const c = await timeProcess(chrome, [...CHROME_FLAGS, `--user-data-dir=${profile}`, "--dump-dom", url]);
    rmSync(profile, { recursive: true, force: true });
    check("chromium", c);
    runs.chromium.push(c);
  }
  const summarize = (xs) =>
    xs.length
      ? {
          medianMs: median(xs.map((x) => x.wallMs)),
          minMs: Math.min(...xs.map((x) => x.wallMs)),
          peakMb: median(xs.map((x) => mb(x.peakBytes))),
        }
      : null;
  return { headlessChicken: summarize(runs.headlessChicken), lightpanda: summarize(runs.lightpanda), chromium: summarize(runs.chromium) };
}

// -------------------------------------------------------------- throughput

const urlsFor = (base, kind) => Array.from({ length: PAGES }, (_, i) => `${base}/${KINDS[kind].path}/${i}`);

async function throughputHeadlessChicken(base, kind) {
  const file = path.join(os.tmpdir(), `headless-chicken-urls-${process.pid}.txt`);
  writeFileSync(file, urlsFor(base, kind).join("\n"));
  const r = await timeProcess(HEADLESS_CHICKEN, ["batch", file, "-j", String(CONCURRENCY), "-s", "h1", "-s", "li.item"]);
  rmSync(file, { force: true });
  const lines = r.stdout.trim().split("\n").map((l) => JSON.parse(l));
  const ok = lines.filter((l) => l.matches?.["li.item"]?.length === 80).length;
  if (ok !== PAGES) throw new Error(`headless-chicken batch (${kind}): only ${ok}/${PAGES} pages correct`);
  return { wallMs: r.wallMs, peakMb: mb(r.peakBytes), pagesPerSec: PAGES / (r.wallMs / 1000) };
}

// Lightpanda's multi-URL mode accepts at most ~128 pages per process, so the
// URLs are split into chunks that run as parallel processes.
const LIGHTPANDA_CHUNK = 125;

async function throughputLightpanda(base, kind, lp) {
  const urls = urlsFor(base, kind);
  const chunks = [];
  for (let i = 0; i < urls.length; i += LIGHTPANDA_CHUNK) chunks.push(urls.slice(i, i + LIGHTPANDA_CHUNK));
  const started = process.hrtime.bigint();
  const runs = await Promise.all(
    chunks.map((chunk) => timeProcess(lp.bin, ["fetch", "--json", "--dump", "html", "--dump-selector", "#items", ...chunk])),
  );
  const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
  let ok = 0;
  for (const r of runs) {
    if (r.code !== 0) throw new Error(`lightpanda batch failed: ${r.stderr.slice(0, 300)}`);
    const { results } = JSON.parse(r.stdout);
    ok += results.filter((x) => !x.error && (x.content.match(ITEM_RE) ?? []).length === 80).length;
  }
  if (ok !== PAGES) throw new Error(`lightpanda (${kind}): only ${ok}/${PAGES} pages correct`);
  // Processes run at the same time, so their peaks add up (an upper bound).
  const peakBytes = runs.reduce((sum, r) => sum + r.peakBytes, 0);
  return { wallMs, peakMb: mb(peakBytes), pagesPerSec: PAGES / (wallMs / 1000), processes: chunks.length };
}

async function throughputChromium(base, kind, chrome) {
  const urls = urlsFor(base, kind);
  const profile = mkdtempSync(path.join(os.tmpdir(), "headless-chicken-bench-"));
  const started = process.hrtime.bigint();
  const browser = await puppeteer.launch({ executablePath: chrome, headless: "shell", args: CHROME_FLAGS.slice(1), userDataDir: profile });
  const launchMs = Number(process.hrtime.bigint() - started) / 1e6;
  const sampler = peakSampler(browser.process().pid, 25);
  let next = 0;
  let ok = 0;
  const worker = async () => {
    const tab = await browser.newPage();
    while (next < urls.length) {
      const url = urls[next++];
      await tab.goto(url, { waitUntil: "load" });
      const items = await tab.evaluate(() => document.querySelectorAll("li.item").length);
      if (items === 80) ok++;
    }
    await tab.close();
  };
  await Promise.all(Array.from({ length: CONCURRENCY }, worker));
  const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
  const peak = await sampler.stop();
  await browser.close();
  rmSync(profile, { recursive: true, force: true });
  if (ok !== PAGES) throw new Error(`chromium (${kind}): only ${ok}/${PAGES} pages correct`);
  return { wallMs, launchMs, peakMb: mb(peak), pagesPerSec: PAGES / (wallMs / 1000) };
}

// ------------------------------------------------------------- screenshots

const isPng = (buf) => buf.length > 8 && buf[1] === 0x50 && buf[2] === 0x4e && buf[3] === 0x47;

async function screenshots(base, chrome, lp) {
  const url = `${base}/page/1`;
  const out = path.join(os.tmpdir(), `headless-chicken-shot-${process.pid}.png`);
  const { readFileSync } = await import("node:fs");
  const runs = { viewport: { headlessChicken: [], lightpanda: [], chromium: [] }, full: { headlessChicken: [], lightpanda: [], chromium: [] } };
  const checkFile = (name) => {
    if (!isPng(readFileSync(out))) throw new Error(`${name} did not write a PNG`);
    rmSync(out, { force: true });
  };
  for (let i = 0; i < RUNS; i++) {
    for (const [mode, extra] of [["viewport", []], ["full", ["--full-page"]]]) {
      const f = await timeProcess(HEADLESS_CHICKEN, ["screenshot", url, "-o", out, "--width", "1280", "--height", "800", ...extra]);
      if (f.code !== 0) throw new Error(`headless-chicken screenshot failed: ${f.stderr.slice(-300)}`);
      checkFile("headless-chicken");
      runs[mode].headlessChicken.push(f);
    }
    if (lp) {
      // Lightpanda draws its layout of the whole page (no separate viewport mode).
      const l = await timeProcess(lp.bin, ["fetch", "--dump", "png", url]);
      if (l.code !== 0) throw new Error(`lightpanda png failed: ${l.stderr.slice(-300)}`);
      runs.full.lightpanda.push(l);
    }
    const profile = mkdtempSync(path.join(os.tmpdir(), "headless-chicken-bench-"));
    const c = await timeProcess(chrome, [...CHROME_FLAGS, `--user-data-dir=${profile}`, "--window-size=1280,800", `--screenshot=${out}`, url]);
    rmSync(profile, { recursive: true, force: true });
    if (c.code !== 0) throw new Error(`chromium screenshot failed: ${c.stderr.slice(-300)}`);
    checkFile("chromium");
    runs.viewport.chromium.push(c);

    // Chromium's CLI cannot capture a full page, so drive it with puppeteer:
    // launch, load, screenshot, close (all included).
    const fullProfile = mkdtempSync(path.join(os.tmpdir(), "headless-chicken-bench-"));
    const started = process.hrtime.bigint();
    const browser = await puppeteer.launch({ executablePath: chrome, headless: "shell", args: CHROME_FLAGS.slice(1), userDataDir: fullProfile });
    const sampler = peakSampler(browser.process().pid, 10);
    const tab = await browser.newPage();
    await tab.setViewport({ width: 1280, height: 800 });
    await tab.goto(url, { waitUntil: "load" });
    const png = await tab.screenshot({ fullPage: true, type: "png" });
    await browser.close();
    const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
    const peakBytes = await sampler.stop();
    rmSync(fullProfile, { recursive: true, force: true });
    if (!isPng(Buffer.from(png))) throw new Error("chromium full-page screenshot is not a PNG");
    runs.full.chromium.push({ wallMs, peakBytes });
  }
  const summarize = (xs) =>
    xs.length ? { medianMs: median(xs.map((x) => x.wallMs)), minMs: Math.min(...xs.map((x) => x.wallMs)), peakMb: median(xs.map((x) => mb(x.peakBytes))) } : null;
  const pick = (m) => ({ headlessChicken: summarize(m.headlessChicken), lightpanda: summarize(m.lightpanda), chromium: summarize(m.chromium) });
  return { viewport: pick(runs.viewport), full: pick(runs.full) };
}

// ------------------------------------------------- repeat visits (serve)

// An agent revisiting pages through `headless-chicken serve`: the HTTP, page and
// screenshot caches skip work when nothing changed.
async function repeatVisits(base) {
  const { spawn, execSync } = await import("node:child_process");
  const port = 17000 + (process.pid % 1000);
  const srv = spawn(HEADLESS_CHICKEN, ["serve", "--addr", `127.0.0.1:${port}`], { stdio: "ignore" });
  try {
    for (let i = 0; i < 100; i++) {
      try {
        await fetch(`http://127.0.0.1:${port}/health`);
        break;
      } catch {
        await new Promise((r) => setTimeout(r, 50));
      }
    }
    const post = (p, body) =>
      fetch(`http://127.0.0.1:${port}${p}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const timed = async (fn) => {
      const t = performance.now();
      await fn();
      return performance.now() - t;
    };
    const twice = async (fn) => ({ first: await timed(fn), repeat: median([await timed(fn), await timed(fn), await timed(fn)]) });
    const urls = urlsFor(base, "js");
    const open = await twice(async () => (await post("/v1/open", { url: `${base}/spa/1`, selectors: ["li.item"] })).json());
    const batch = await twice(async () => (await post("/v1/batch", { urls, selectors: ["li.item"] })).json());
    const shot = await twice(async () => (await post("/v1/screenshot", { url: `${base}/page/1`, full_page: true })).arrayBuffer());
    const rssMb = Number(execSync(`ps -o rss= -p ${srv.pid}`).toString().trim()) / 1024;
    return { open, batch, shot, rssMb };
  } finally {
    srv.kill();
  }
}

// ------------------------------------------------------------------ report

const ratio = (a, b) => `${(a / b).toFixed(1)}×`;
const f1 = (n) => (n == null ? "n/a" : n.toFixed(1));
const cell = (n, unit) => (n == null ? "n/a" : `${n.toFixed(1)} ${unit}`);

function coldTable(cold) {
  const { headlessChicken: f, lightpanda: l, chromium: c } = cold;
  const vs = (other, mine, word) => {
    if (!other) return "n/a";
    if (word === "less" && other < mine) return `${ratio(mine, other)} more`;
    if (word === "faster" && other < mine) return `${ratio(mine, other)} slower`;
    return `${ratio(other, mine)} ${word}`.trim();
  };
  return `| | Headless Chicken | Lightpanda | Chromium | vs Lightpanda | vs Chromium |
|---|---:|---:|---:|---:|---:|
| Wall time (median) | **${f1(f.medianMs)} ms** | ${cell(l?.medianMs, "ms")} | ${cell(c?.medianMs, "ms")} | ${vs(l?.medianMs, f.medianMs, "faster")} | ${vs(c.medianMs, f.medianMs, "faster")} |
| Wall time (best) | **${f1(f.minMs)} ms** | ${cell(l?.minMs, "ms")} | ${cell(c?.minMs, "ms")} | ${vs(l?.minMs, f.minMs, "")} | ${vs(c.minMs, f.minMs, "")} |
| Peak memory | **${f1(f.peakMb)} MB** | ${cell(l?.peakMb, "MB")} | ${cell(c?.peakMb, "MB")} | ${vs(l?.peakMb, f.peakMb, "less")} | ${vs(c.peakMb, f.peakMb, "less")} |`;
}

function throughputTable(t) {
  const { headlessChicken: f, lightpanda: l, chromium: c } = t;
  const vs = (other, mine, word) => {
    if (!other) return "n/a";
    if (word === "less" && other < mine) return `${ratio(mine, other)} more`;
    if (word === "faster" && other < mine) return `${ratio(mine, other)} slower`;
    return `${ratio(other, mine)} ${word}`.trim();
  };
  return `| | Headless Chicken | Lightpanda | Chromium | vs Lightpanda | vs Chromium |
|---|---:|---:|---:|---:|---:|
| Total time | **${f1(f.wallMs)} ms** | ${cell(l?.wallMs, "ms")} | ${cell(c?.wallMs, "ms")} | ${vs(l?.wallMs, f.wallMs, "faster")} | ${vs(c.wallMs, f.wallMs, "faster")} |
| Pages / second | **${f1(f.pagesPerSec)}** | ${f1(l?.pagesPerSec)} | ${f1(c.pagesPerSec)} | ${l ? ratio(f.pagesPerSec, l.pagesPerSec) : "n/a"} | ${ratio(f.pagesPerSec, c.pagesPerSec)} |
| Peak memory | **${f1(f.peakMb)} MB** | ${cell(l?.peakMb, "MB")} | ${cell(c?.peakMb, "MB")} | ${vs(l?.peakMb, f.peakMb, "less")} | ${vs(c.peakMb, f.peakMb, "less")} |`;
}

async function main() {
  console.log("Locating browsers (downloads on first run)…");
  const { executable: chrome, buildId } = await chromium();
  const lp = await lightpanda();
  const { server, base } = await startServer();
  const results = {};
  try {
    for (const kind of Object.keys(KINDS)) {
      console.log(`[${kind}] cold start (${RUNS} runs each)…`);
      const cold = await coldStart(base, kind, chrome, lp);
      console.log(`[${kind}] throughput (${PAGES} pages)…`);
      const throughput = {
        headlessChicken: await throughputHeadlessChicken(base, kind),
        lightpanda: lp ? await throughputLightpanda(base, kind, lp) : null,
        chromium: await throughputChromium(base, kind, chrome),
      };
      results[kind] = { cold, throughput };
    }
    console.log(`[screenshots] ${RUNS} runs each…`);
    results.screenshots = await screenshots(base, chrome, lp);
    console.log("[repeat visits] headless-chicken serve…");
    results.repeat = await repeatVisits(base);

    const machine = `${os.cpus()[0].model}, ${os.cpus().length} cores, ${Math.round(os.totalmem() / 2 ** 30)} GB RAM, ${os.platform()} ${os.release()}`;
    const md = `# Benchmark results

Generated by \`make bench\` on ${new Date().toISOString().slice(0, 10)}.

- **Machine:** ${machine} (load average at start: ${os.loadavg().map((l) => l.toFixed(1)).join(" / ")})
- **Headless Chicken:** release build (\`target/release/headless-chicken\`), JavaScript enabled
- **Lightpanda:** ${lp ? lp.version : "not available on this platform"} (official nightly, telemetry disabled)
- **Chromium:** chrome-headless-shell ${buildId}

Every result is verified (the 80 list items must be present) before it counts.

## Static pages (~100 KB server-rendered HTML)

### Cold start: launch, load one page, extract, exit

Median of ${RUNS} runs, each in a fresh process (fresh profile for Chromium).

${coldTable(results.static.cold)}

### Throughput: ${PAGES} pages

${throughputTable(results.static.throughput)}

## JavaScript-rendered pages (content built by an inline script)

### Cold start

${coldTable(results.js.cold)}

### Throughput: ${PAGES} pages

${throughputTable(results.js.throughput)}

## Screenshots (static page, 1280 px wide)

Launch, load, render, write a PNG, exit. Median of ${RUNS} runs.

### Viewport (1280×800)

${coldTable(results.screenshots.viewport)}

### Full page

${coldTable(results.screenshots.full)}

Lightpanda has no viewport mode, so it only appears in the full-page
table. Its PNG output is a layout preview (it skips most CSS painting, such
as backgrounds and table layout), while Headless Chicken and Chromium paint the
styled page. Chromium's full-page numbers include puppeteer's launch and
connection, since its command line cannot capture a full page.

## Repeat visits through \`headless-chicken serve\` (Headless Chicken only)

What an agent sees when it comes back to pages that have not changed. The
HTTP cache, page cache (keyed by a hash of the downloaded HTML) and
screenshot cache (keyed by a hash of the post-JavaScript HTML) skip work.
Times include the HTTP round trip to the local API.

| | First visit | Repeat visit | Speed-up |
|---|---:|---:|---:|
| Open one JS-rendered page | ${f1(results.repeat.open.first)} ms | **${f1(results.repeat.open.repeat)} ms** | ${ratio(results.repeat.open.first, results.repeat.open.repeat)} |
| Batch of ${PAGES} JS-rendered pages | ${f1(results.repeat.batch.first)} ms | **${f1(results.repeat.batch.repeat)} ms** | ${ratio(results.repeat.batch.first, results.repeat.batch.repeat)} |
| Full-page screenshot | ${f1(results.repeat.shot.first)} ms | **${f1(results.repeat.shot.repeat)} ms** | ${ratio(results.repeat.shot.first, results.repeat.shot.repeat)} |

Server memory afterwards: ${f1(results.repeat.rssMb)} MB (cache budgets: 32 MB
HTTP, 32 MB pages, 32 MB screenshots).

## Method

- Throughput includes process/browser launch for all three. Headless Chicken runs
  \`headless-chicken batch -j ${CONCURRENCY}\`. Lightpanda runs \`lightpanda fetch --json\`
  (its multi-page mode, at most ~128 URLs per process) as parallel processes
  of ${LIGHTPANDA_CHUNK} URLs. Chromium is driven by puppeteer-core with ${CONCURRENCY} tabs.
- Peak memory is the summed RSS of every process in a browser's process tree,
  sampled every 15–25 ms plus the kernel's max RSS for the root process.
  Summed RSS counts memory shared between processes more than once, so
  multi-process figures (Chromium, parallel Lightpanda) are upper bounds.
- Headless Chicken does not compute layout or paint for these runs (no screenshot was
  requested); Chromium always does. Lightpanda and Headless Chicken both run JavaScript.
`;
    writeFileSync(path.join(here, "RESULTS.md"), md);
    mkdirSync(path.join(here, "results"), { recursive: true });
    writeFileSync(
      path.join(here, "results", "latest.json"),
      JSON.stringify({ machine, chromium: buildId, lightpanda: lp?.version, runs: RUNS, pages: PAGES, concurrency: CONCURRENCY, results }, null, 2),
    );
    console.log(md);
  } finally {
    server.close();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
