# Puppeteer and Playwright

`headless-chicken cdp` speaks the Chrome DevTools Protocol, so scripts written
for Chrome can connect to Headless Chicken instead.

```sh
headless-chicken cdp            # listens on 127.0.0.1:9222
```

```js
// Puppeteer
import puppeteer from "puppeteer-core";
const browser = await puppeteer.connect({ browserURL: "http://127.0.0.1:9222" });
const page = await browser.newPage();
await page.goto("https://example.com");
console.log(await page.title());
await browser.close();
```

```js
// Playwright
import { chromium } from "playwright-core";
const browser = await chromium.connectOverCDP("http://127.0.0.1:9222");
const context = await browser.newContext();
const page = await context.newPage();
await page.goto("https://example.com");
await page.getByRole("link").first().click();
await browser.close();
```

A WebSocket address works too: `ws://127.0.0.1:9222/devtools/browser`.
Checked with puppeteer-core 26.3 and playwright-core 1.66.

## Who may connect

Whoever reaches the server controls the browser, so by default it listens on
this machine only and refuses:

- requests with an `Origin` or from another site, so web pages you visit
  cannot use it. `--allow-origin https://tool.example` makes an exception.
- requests whose `Host` is neither an IP address nor `localhost`, which stops
  names that are pointed at your machine.

`--token SECRET` (or `HEADLESS_CHICKEN_CDP_TOKEN`) asks every client for
`?token=SECRET` or `Authorization: Bearer SECRET`. Set one whenever `--host` is
not a loopback address, and put TLS in front, since the server speaks plain
HTTP. Both libraries take the token in the WebSocket address,
`ws://host:9222/devtools/browser?token=SECRET`, or as a header through their
`headers` option.

`--block-private` keeps pages away from localhost and the local network. File
uploads read files of the server's machine; they are off when `--host` is not
a loopback address, unless `--allow-files` is given.

Connections, pages, contexts, message size, kept response bodies and storage
all have limits. Pages stay for a minute after their client has left (`--keep`),
so a script can connect again.

## What works

- Pages and contexts with their own cookies and storage, popups, `close`.
- `goto`, `reload`, back and forward, `setContent`, waiting for navigations,
  the network, selectors and functions.
- `evaluate` with arguments and handles, `$eval`, locators, `getByRole`,
  `getByText`, XPath, shadow roots, exposed functions, scripts for new
  documents, console messages, page errors.
- Clicks, hovering, the wheel, typing, keys, `fill`, `select`, `check`, file
  inputs, dialogs.
- Screenshots of the view, an element, a clip or the full page.
- PDF of the page, with paper size, scale and landscape. The widest margin is
  used on all sides; headers, footers and page ranges are left out.
- Request and response events with bodies, interception of requests
  (continue, fulfill, abort), basic authentication, extra headers, offline.
- View size, user agent, language, and colour scheme in `matchMedia`.

## What differs from Chrome

These answer with an error that says so: video and screencasts, another
time zone, geolocation, turning JavaScript off, ignoring certificate errors, a
proxy for one context, interception of responses, and navigating a child frame.
A command the server does not know is answered with `'X' wasn't found`.

- Isolated worlds share the page's globals. A page can see and change what a
  script leaves there.
- Child frames can be read but are not laid out: no clicks inside them, and
  exposed functions and scripts for new documents do not reach them.
- Pictures, stylesheets and fonts are downloaded only when something needs
  the layout, so their requests may come late or not at all. Requests by
  `XMLHttpRequest` are reported as `fetch`, WebSocket messages not at all.
- Screenshots do not show scroll positions inside elements, and always have
  an opaque background. Emulated media do not change the styles of the page.
- When a navigation fails the page before it stays, instead of an error page.
- Drag and drop events are not sent. Forms with files are not sent as
  multipart.
- A command waits while a script of the page runs, up to the page's script
  time limit.
- `Browser.close` closes what the client opened. The server keeps running.
