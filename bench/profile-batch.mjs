// Profiles a large batch with macOS `sample` while serving the fixtures.
//
//   node profile-batch.mjs path/to/headless-chicken out.txt [page|spa]
//
// Build the binary with symbols first, for example:
//   CARGO_TARGET_DIR=target/prof CARGO_PROFILE_RELEASE_STRIP=false \
//   CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo build --release -p headless-chicken-cli
//
// Everything stays asynchronous: the fixture server runs in this process, so
// blocking the event loop would stall the browser under test.

import { spawn } from "node:child_process";
import { writeFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { startServer } from "./fixtures.mjs";

const [bin, out, kind = "page"] = process.argv.slice(2);
const { server, base } = await startServer();
const file = path.join(os.tmpdir(), `headless-chicken-profile-${process.pid}.txt`);
writeFileSync(file, Array.from({ length: 20000 }, (_, i) => `${base}/${kind}/${i % 500}`).join("\n"));

const exited = (child) => new Promise((resolve) => child.on("exit", resolve));
const browser = spawn(path.resolve(bin), ["batch", file, "-j", "32", "-s", "li.item", "--no-cache"], { stdio: "ignore" });
const started = Date.now();
await new Promise((r) => setTimeout(r, 200));
await exited(spawn("sample", [String(browser.pid), "2", "5", "-file", out], { stdio: "ignore" }));
await exited(browser);
console.log(`batch of 20000 ${kind} pages: ${Date.now() - started} ms`);
rmSync(file, { force: true });
server.close();
