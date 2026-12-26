// Runs against a real browser: set HEADLESS_CHICKEN_PATH to the program.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { after, before, test } from "node:test";

import { HeadlessChickenError, connect, launch } from "../dist/index.js";

const PAGE = `<title>Shop</title><h1>Eggs</h1><a href="/cart">Cart</a>
  <table><tr><th>Size<th>Price<tr><td>L<td>3</table>
  <form action="/cart"><input name="q" placeholder="Search"><button>Go</button></form>
  <script>document.body.append("Loaded by script")</script>`;

let site, browser, url;
before(async () => {
  site = createServer((request, response) => {
    response.setHeader("content-type", "text/html");
    response.end(request.url.startsWith("/cart") ? `<title>Cart</title>${request.url}` : PAGE);
  });
  await new Promise((resolve) => site.listen(0, "127.0.0.1", resolve));
  url = `http://127.0.0.1:${site.address().port}/`;
  browser = await launch();
});
after(async () => {
  site.close();
  await browser?.close();
});

test("reads pages", async () => {
  const report = await browser.open(url, { selectors: ["h1"], tables: true, links: true });
  assert.equal(report.title, "Shop");
  assert.equal(report.matches.h1[0].text, "Eggs");
  assert.deepEqual(report.tables, [{ headers: ["Size", "Price"], rows: [["L", "3"]] }]);
  assert.deepEqual(report.links, [{ text: "Cart", href: `${url}cart` }]);
  assert.match(await browser.text(url), /Loaded by script/);
  assert.doesNotMatch(await browser.text(url, { js: false }), /Loaded by script/);
  assert.match(await browser.markdown(url), /^# Eggs\n/);
  assert.match(await browser.html(url), /<h1>Eggs<\/h1>/);
  assert.equal((await browser.links(url)).length, 1);
});

test("opens many pages", async () => {
  const [page, failed] = await browser.openAll([url, "http://127.0.0.1:1/"]);
  assert.equal(page.title, "Shop");
  assert.ok(failed instanceof HeadlessChickenError);
});

test("takes pictures and saves documents", async () => {
  const png = await browser.screenshot(url, { width: 300, height: 200, fullPage: true });
  assert.equal(png.subarray(1, 4).toString(), "PNG");
  assert.equal(png.readUInt32BE(16), 300);
  const jpeg = await browser.screenshot(url, { format: "jpeg", quality: 50 });
  assert.equal(jpeg.readUInt16BE(0), 0xffd8);
  assert.equal((await browser.pdf(url, { paper: "a5" })).subarray(0, 5).toString(), "%PDF-");
});

test("drives a page", async () => {
  const page = await browser.newPage(url);
  assert.equal(await page.eval("document.title"), "Shop");
  assert.ok((await page.snapshot()).some((e) => e.role === "button" && e.text === "Go"));
  await page.fill("text=Search", "brown eggs");
  await page.click("text=Go");
  assert.equal(page.url, `${url}cart?q=brown+eggs`);
  assert.match((await page.extract({ text: true })).text, /brown/);
  await page.back();
  assert.equal(page.url, url);
  assert.equal((await page.screenshot()).subarray(1, 4).toString(), "PNG");
  await assert.rejects(page.click("#none"), { code: "element_not_found" });
  await page.close();
  await assert.rejects(page.click("#none"), { code: "session_not_found", status: 404 });
});

test("reports failures", async () => {
  await assert.rejects(browser.open("ftp://x"), HeadlessChickenError);
  await assert.rejects(browser.newPage("http://127.0.0.1:1/"), HeadlessChickenError);
  await assert.rejects(connect("http://127.0.0.1:1").open(url), { code: "unreachable" });
  await assert.rejects(launch({ path: "no-such-program" }), { code: "not_started" });
});
