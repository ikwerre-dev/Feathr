// Feathr vs headless Chromium on identical local fixture pages.
//
//   node run.mjs [--runs 15] [--pages 500] [--concurrency 32]
//
// Scenarios
//   1. Cold start: launch, load one page, extract, exit. Fresh process each run.
//   2. Throughput: load N pages, extract the item list.
//
// Contenders: Feathr, Lightpanda (nightly, its own CLI) and Chromium
// (chrome-headless-shell). All browsers fetch the same bytes from the same local server. Feathr does
// not run JavaScript or layout yet (see README); the fixtures contain neither
// scripts nor subresources, so Chromium is not penalised for work Feathr skips.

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
const FEATHR = path.resolve(here, "../target/release/feathr");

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

async function coldStart(base, chrome, lp) {
  const url = `${base}/page/1`;
  const results = { feathr: [], lightpanda: [], chromium: [] };
  // Warm the OS file cache once for each binary so we measure the browser,
  // not the disk.
  await timeProcess(FEATHR, ["open", url, "--compact"]);
  for (let i = 0; i < RUNS; i++) {
    const f = await timeProcess(FEATHR, ["open", url, "-s", "h1", "-s", "li.item", "--compact"]);
    if (f.code !== 0 || !f.stdout.includes("Fixture page 1")) throw new Error(`feathr failed: ${f.stderr}`);
    results.feathr.push(f);

    if (lp) {
      const l = await timeProcess(lp.bin, ["fetch", "--dump", "html", url]);
      if (l.code !== 0 || !l.stdout.includes("Fixture page 1")) throw new Error(`lightpanda failed: ${l.stderr.slice(-500)}`);
      results.lightpanda.push(l);
    }

    const profile = mkdtempSync(path.join(os.tmpdir(), "feathr-bench-"));
    const c = await timeProcess(chrome, [...CHROME_FLAGS, `--user-data-dir=${profile}`, "--dump-dom", url]);
    rmSync(profile, { recursive: true, force: true });
    if (c.code !== 0 || !c.stdout.includes("Fixture page 1")) throw new Error(`chromium failed: ${c.stderr.slice(-500)}`);
    results.chromium.push(c);
  }
  const summarize = (xs) => ({
    medianMs: median(xs.map((x) => x.wallMs)),
    minMs: Math.min(...xs.map((x) => x.wallMs)),
    peakMb: median(xs.map((x) => mb(x.peakBytes))),
  });
  return {
    feathr: summarize(results.feathr),
    lightpanda: lp ? summarize(results.lightpanda) : null,
    chromium: summarize(results.chromium),
  };
}

async function throughputFeathr(base) {
  const file = path.join(os.tmpdir(), `feathr-urls-${process.pid}.txt`);
  writeFileSync(file, Array.from({ length: PAGES }, (_, i) => `${base}/page/${i}`).join("\n"));
  const r = await timeProcess(FEATHR, ["batch", file, "-j", String(CONCURRENCY), "-s", "h1", "-s", "li.item"]);
  rmSync(file, { force: true });
  const lines = r.stdout.trim().split("\n").map((l) => JSON.parse(l));
  const ok = lines.filter((l) => l.matches?.["li.item"]?.length === 80).length;
  if (ok !== PAGES) throw new Error(`feathr batch: only ${ok}/${PAGES} pages correct`);
  return { wallMs: r.wallMs, peakMb: mb(r.peakBytes), pagesPerSec: PAGES / (r.wallMs / 1000) };
}

// Lightpanda's multi-URL mode accepts at most ~128 pages per process, so the
// URLs are split into chunks that run as parallel processes.
const LIGHTPANDA_CHUNK = 125;

async function throughputLightpanda(base, lp) {
  const urls = Array.from({ length: PAGES }, (_, i) => `${base}/page/${i}`);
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
    ok += results.filter((x) => !x.error && (x.content.match(/class="item"/g) ?? []).length === 80).length;
  }
  if (ok !== PAGES) throw new Error(`lightpanda: only ${ok}/${PAGES} pages correct`);
  // Processes run at the same time, so their peaks add up (an upper bound).
  const peakBytes = runs.reduce((sum, r) => sum + r.peakBytes, 0);
  return { wallMs, peakMb: mb(peakBytes), pagesPerSec: PAGES / (wallMs / 1000), processes: chunks.length };
}

async function throughputChromium(base, chrome) {
  const profile = mkdtempSync(path.join(os.tmpdir(), "feathr-bench-"));
  const started = process.hrtime.bigint();
  const browser = await puppeteer.launch({
    executablePath: chrome,
    headless: "shell",
    args: CHROME_FLAGS.slice(1),
    userDataDir: profile,
  });
  const launchedMs = Number(process.hrtime.bigint() - started) / 1e6;
  const sampler = peakSampler(browser.process().pid, 25);
  let next = 0;
  let ok = 0;
  const worker = async () => {
    const tab = await browser.newPage();
    while (next < PAGES) {
      const id = next++;
      await tab.goto(`${base}/page/${id}`, { waitUntil: "load" });
      const data = await tab.evaluate(() => ({
        h1: document.querySelector("h1")?.textContent,
        items: document.querySelectorAll("li.item").length,
      }));
      if (data.items === 80) ok++;
    }
    await tab.close();
  };
  await Promise.all(Array.from({ length: CONCURRENCY }, worker));
  const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
  const peak = await sampler.stop();
  await browser.close();
  rmSync(profile, { recursive: true, force: true });
  if (ok !== PAGES) throw new Error(`chromium: only ${ok}/${PAGES} pages correct`);
  return { wallMs, launchMs: launchedMs, peakMb: mb(peak), pagesPerSec: PAGES / (wallMs / 1000) };
}

const x = (a, b) => `${(a / b).toFixed(1)}×`;
const f1 = (n) => n.toFixed(1);

async function main() {
  console.log("Locating browsers (downloads on first run)…");
  const { executable: chrome, buildId } = await chromium();
  const lp = await lightpanda();
  const { server, base } = await startServer();
  try {
    console.log(`Cold start (${RUNS} runs each)…`);
    const cold = await coldStart(base, chrome, lp);
    console.log(`Throughput (${PAGES} pages)…`);
    const tf = await throughputFeathr(base);
    const tl = lp ? await throughputLightpanda(base, lp) : null;
    const tc = await throughputChromium(base, chrome);

    const machine = `${os.cpus()[0].model}, ${os.cpus().length} cores, ${Math.round(os.totalmem() / 2 ** 30)} GB RAM, ${os.platform()} ${os.release()}`;
    const na = "n/a";
    const lpCell = (v, unit) => (v == null ? na : `${f1(v)} ${unit}`.trim());
    const md = `# Benchmark results

Generated by \`make bench\` on ${new Date().toISOString().slice(0, 10)}.

- **Machine:** ${machine}
- **Feathr:** release build (\`target/release/feathr\`)
- **Lightpanda:** ${lp ? lp.version : "not available on this platform"} (official nightly, telemetry disabled)
- **Chromium:** chrome-headless-shell ${buildId}
- **Pages:** self-contained ~100 KB HTML fixtures (no scripts, no subresources) from a local server

## Cold start: launch, load one page, extract, exit

Median of ${RUNS} runs, each in a fresh process (fresh profile for Chromium).

| | Feathr | Lightpanda | Chromium | vs Lightpanda | vs Chromium |
|---|---:|---:|---:|---:|---:|
| Wall time (median) | **${f1(cold.feathr.medianMs)} ms** | ${lpCell(cold.lightpanda?.medianMs, "ms")} | ${f1(cold.chromium.medianMs)} ms | ${cold.lightpanda ? x(cold.lightpanda.medianMs, cold.feathr.medianMs) + " faster" : na} | ${x(cold.chromium.medianMs, cold.feathr.medianMs)} faster |
| Wall time (best) | **${f1(cold.feathr.minMs)} ms** | ${lpCell(cold.lightpanda?.minMs, "ms")} | ${f1(cold.chromium.minMs)} ms | ${cold.lightpanda ? x(cold.lightpanda.minMs, cold.feathr.minMs) : na} | ${x(cold.chromium.minMs, cold.feathr.minMs)} |
| Peak memory | **${f1(cold.feathr.peakMb)} MB** | ${lpCell(cold.lightpanda?.peakMb, "MB")} | ${f1(cold.chromium.peakMb)} MB | ${cold.lightpanda ? x(cold.lightpanda.peakMb, cold.feathr.peakMb) + " less" : na} | ${x(cold.chromium.peakMb, cold.feathr.peakMb)} less |

## Throughput: ${PAGES} pages

Includes process/browser launch for all three. Feathr: \`feathr batch -j ${CONCURRENCY}\`.
Lightpanda: \`lightpanda fetch --json\` (its multi-page mode, at most ~128 URLs per process) as ${tl?.processes ?? 0} parallel processes of ${LIGHTPANDA_CHUNK} URLs; peak memory is the sum of their peaks.
Chromium: puppeteer-core with ${CONCURRENCY} tabs.

| | Feathr | Lightpanda | Chromium | vs Lightpanda | vs Chromium |
|---|---:|---:|---:|---:|---:|
| Total time | **${f1(tf.wallMs)} ms** | ${lpCell(tl?.wallMs, "ms")} | ${f1(tc.wallMs)} ms | ${tl ? x(tl.wallMs, tf.wallMs) + " faster" : na} | ${x(tc.wallMs, tf.wallMs)} faster |
| Pages / second | **${f1(tf.pagesPerSec)}** | ${lpCell(tl?.pagesPerSec, "")} | ${f1(tc.pagesPerSec)} | ${tl ? x(tf.pagesPerSec, tl.pagesPerSec) : na} | ${x(tf.pagesPerSec, tc.pagesPerSec)} |
| Peak memory | **${f1(tf.peakMb)} MB** | ${lpCell(tl?.peakMb, "MB")} | ${f1(tc.peakMb)} MB | ${tl ? x(tl.peakMb, tf.peakMb) + " less" : na} | ${x(tc.peakMb, tf.peakMb)} less |

## How to read this

- **Feathr 0.1 does not execute JavaScript, compute layout or paint.**
  Lightpanda runs JavaScript (V8); Chromium runs JavaScript, layout and paint.
  These numbers show what Feathr costs for the work it does today (fetch,
  parse, query, sign), not a like-for-like comparison of full browsers.
  They will be re-measured as JavaScript (0.2) and rendering (0.4) land.
- Peak memory is the summed RSS of every process in the browser's process
  tree, sampled every 15–25 ms plus the kernel's max RSS for the root
  process. Summed RSS counts memory shared between Chromium's processes more
  than once, so Chromium's figure is an upper bound.
`;
    writeFileSync(path.join(here, "RESULTS.md"), md);
    mkdirSync(path.join(here, "results"), { recursive: true });
    writeFileSync(
      path.join(here, "results", "latest.json"),
      JSON.stringify(
        { machine, chromium: buildId, lightpanda: lp?.version, runs: RUNS, pages: PAGES, concurrency: CONCURRENCY, cold, throughput: { feathr: tf, lightpanda: tl, chromium: tc } },
        null,
        2,
      ),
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
