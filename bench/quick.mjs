// Headless Chicken-only quick benchmark for comparing builds while optimizing.
//
//   node quick.mjs [path/to/headless-chicken] [--runs 15]
//
// Prints medians for: cold start (static, JS), 500-page batches (static, JS)
// and a full-page screenshot. Use `make bench` for the full comparison.

import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { writeFileSync, rmSync } from "node:fs";
import { startServer } from "./fixtures.mjs";
import { mb, median, timeProcess } from "./measure.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const bin = process.argv[2] && !process.argv[2].startsWith("--") ? path.resolve(process.argv[2]) : path.resolve(here, "../target/release/headless-chicken");
const runsArg = process.argv.indexOf("--runs");
const RUNS = runsArg > 0 ? Number(process.argv[runsArg + 1]) : 15;

const { server, base } = await startServer();
const results = {};
async function measure(name, args, runs = RUNS) {
  const times = [];
  const mem = [];
  const instr = [];
  for (let i = 0; i < runs; i++) {
    const r = await timeProcess(bin, args);
    if (r.code !== 0 && r.code !== 2) throw new Error(`${name}: ${r.stderr.slice(-300)}`);
    times.push(r.wallMs);
    mem.push(mb(r.peakBytes));
    instr.push(r.instructions);
  }
  results[name] = { ms: median(times), mb: median(mem), minstr: median(instr) / 1e6 };
}
try {
  await timeProcess(bin, ["--version"]);
  await measure("cold static", ["open", `${base}/page/1`, "-s", "li.item", "--compact"]);
  await measure("cold js", ["open", `${base}/spa/1`, "-s", "li.item", "--compact"]);
  for (const kind of ["page", "spa"]) {
    const file = path.join(os.tmpdir(), `headless-chicken-quick-${process.pid}.txt`);
    writeFileSync(file, Array.from({ length: 500 }, (_, i) => `${base}/${kind}/${i}`).join("\n"));
    await measure(`batch500 ${kind === "page" ? "static" : "js"}`, ["batch", file, "-j", "32", "-s", "li.item"], Math.max(5, Math.round(RUNS / 3)));
    rmSync(file, { force: true });
  }
  const out = path.join(os.tmpdir(), `headless-chicken-quick-${process.pid}.png`);
  await measure("screenshot full", ["screenshot", `${base}/page/1`, "-o", out, "--full-page"]);
  rmSync(out, { force: true });
} finally {
  server.close();
}
console.log(`load ${os.loadavg().map((l) => l.toFixed(1)).join("/")}  ${bin}`);
// Instructions are the stable number to compare builds on a busy machine;
// wall time is shown for reference.
for (const [name, r] of Object.entries(results))
  console.log(`${name.padEnd(18)} ${r.minstr.toFixed(1).padStart(8)} M instr ${r.ms.toFixed(1).padStart(7)} ms ${r.mb.toFixed(1).padStart(6)} MB`);
