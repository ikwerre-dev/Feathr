# Headless Chicken for TypeScript and JavaScript

Client for the [Headless Chicken](https://github.com/ikwerre-dev/headless-chicken)
headless browser. No dependencies; needs Node.js 20 or newer and the
`headless-chicken` program.

```ts
import { launch } from "headless-chicken";

const browser = await launch(); // or connect("http://127.0.0.1:7070", { token })

console.log(await browser.markdown("https://example.com"));

const report = await browser.open("https://example.com", { selectors: ["h1"], links: true });
await writeFile("page.png", await browser.screenshot("https://example.com", { fullPage: true }));
await writeFile("page.pdf", await browser.pdf("https://example.com", { paper: "a4" }));

// Drive a live page.
const page = await browser.newPage("https://quotes.toscrape.com/login");
await page.fill("#username", "ada");
await page.fill("#password", "secret");
await page.click("text=Login");
const { matches } = await page.extract({ selectors: [".quote .text"] });
await page.close();

await browser.close();
```

`launch` runs the program named by `path`, the variable `HEADLESS_CHICKEN_PATH`
or `headless-chicken`. Failures are `HeadlessChickenError`s with a stable
`code`, such as `timeout` or `element_not_found`.

## Development

```bash
npm install
HEADLESS_CHICKEN_PATH=../../target/release/headless-chicken npm test
```
