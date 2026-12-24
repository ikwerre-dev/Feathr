// Process timing and memory helpers.

import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";

const run = promisify(execFile);

/** Summed RSS (bytes) of a process and all of its descendants. */
export async function treeRss(rootPid) {
  let stdout;
  try {
    ({ stdout } = await run("ps", ["-A", "-o", "pid=,ppid=,rss="]));
  } catch {
    return 0;
  }
  const children = new Map();
  const rss = new Map();
  for (const line of stdout.split("\n")) {
    const [pid, ppid, kb] = line.trim().split(/\s+/).map(Number);
    if (!pid) continue;
    rss.set(pid, kb * 1024);
    if (!children.has(ppid)) children.set(ppid, []);
    children.get(ppid).push(pid);
  }
  let total = 0;
  const stack = [rootPid];
  while (stack.length) {
    const pid = stack.pop();
    total += rss.get(pid) ?? 0;
    stack.push(...(children.get(pid) ?? []));
  }
  return total;
}

/** Samples the peak summed RSS of a process tree until stopped. */
export function peakSampler(pid, intervalMs = 15) {
  let peak = 0;
  let stopped = false;
  const loop = (async () => {
    while (!stopped) {
      peak = Math.max(peak, await treeRss(pid));
      await new Promise((r) => setTimeout(r, intervalMs));
    }
  })();
  return {
    async stop() {
      stopped = true;
      await loop;
      return peak;
    },
  };
}

/**
 * Runs a command to completion. Returns wall time, stdout and the peak RSS
 * of its whole process tree (sampled, plus the kernel's max RSS for the
 * root process when available via /usr/bin/time).
 */
export function timeProcess(cmd, args) {
  return new Promise((resolve, reject) => {
    const isMac = process.platform === "darwin";
    const timeArgs = isMac ? ["-l", cmd, ...args] : ["-v", cmd, ...args];
    const started = process.hrtime.bigint();
    const child = spawn("/usr/bin/time", timeArgs, { stdio: ["ignore", "pipe", "pipe"] });
    const sampler = peakSampler(child.pid);
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => (stdout += d));
    child.stderr.on("data", (d) => (stderr += d));
    child.on("error", reject);
    child.on("close", async (code) => {
      const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
      const sampled = await sampler.stop();
      let kernelMax = 0;
      const mac = /(\d+)\s+maximum resident set size/.exec(stderr);
      const linux = /Maximum resident set size \(kbytes\):\s*(\d+)/.exec(stderr);
      if (mac) kernelMax = Number(mac[1]);
      if (linux) kernelMax = Number(linux[1]) * 1024;
      // CPU work done, independent of machine load (macOS /usr/bin/time -l).
      const instructions = Number(/(\d+)\s+instructions retired/.exec(stderr)?.[1] ?? 0);
      const cycles = Number(/(\d+)\s+cycles elapsed/.exec(stderr)?.[1] ?? 0);
      resolve({ code, wallMs, stdout, stderr, peakBytes: Math.max(sampled, kernelMax), instructions, cycles });
    });
  });
}

export const median = (xs) => {
  const s = [...xs].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
};

export const mb = (bytes) => bytes / (1024 * 1024);
