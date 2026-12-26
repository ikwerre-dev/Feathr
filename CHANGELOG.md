# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- A [/comparison](https://headless-chicken.pxxl.pro/comparison) page on the
  website, with its scripts and raw results in `bench/comparison`.
- Pages as PDF: `headless-chicken pdf`, `POST /v1/pdf` and `Browser::pdf`, and
  `page.pdf()` of Puppeteer and Playwright. Text stays text, links work, and
  headings make an outline.
- Pages as data: `html`, `markdown`, `tables` and `metadata` in extracts, with
  the commands `html`, `markdown`, `text`, `links` and `eval`.
- JPEG screenshots (`format`, `quality`, or a file name ending in `.jpg`).
- Proxies: `--proxy` and `--no-proxy`, for HTTP, HTTPS and SOCKS5.
- `headless-chicken serve --token`: answer only requests with the token.
- Clients for TypeScript and Python in `sdk/`.
- Puppeteer and Playwright scripts can connect: `headless-chicken cdp` serves
  the Chrome DevTools Protocol on localhost, refuses requests from web pages
  and can ask for a token. See [docs/CDP.md](docs/CDP.md).
- `Browser::tab` in the library: a page that runs in real time, with a
  `Traffic` that sees, answers or refuses its requests.
- `document.evaluate` (XPath).
- WebAssembly: functions are turned into JavaScript the first time they are
  called and run under the same time and memory limits as every script.
- Web workers and shared workers, each with a global object of its own, on
  the page's thread.
- Canvases that draw: the 2D context with gradients, patterns, shadows, text
  and images, `OffscreenCanvas`, `ImageBitmap`, `toDataURL` and `toBlob`.
  What scripts draw shows in screenshots. Images load for scripts, with
  `naturalWidth`, `decode` and their events.
- WebGL 1 and 2 in software.
- Shadow DOM, with slots and scoped styles, in queries and in screenshots;
  dialogs, popovers and the documents of frames.
- `crypto.subtle`, `FileReader`, `FormData` with files, `IndexedDB` and
  performance measurements.
- Scripts see the page laid out: `getBoundingClientRect`, `offsetWidth` and
  its relatives, `elementFromPoint`, scrolling, `getComputedStyle`,
  `CSS.supports` and `ResizeObserver` answer from the same engine that draws
  screenshots. Pages that never ask pay nothing for it.
- `MutationObserver` reports changes.
- Page scripts can talk to servers the way they do in a browser: `fetch` and
  `XMLHttpRequest` with every method, bodies (text, forms, files, bytes),
  response headers and the cookies of the session, plus `WebSocket`,
  `EventSource` and `navigator.sendBeacon`. Requests to other origins that
  need permission ask for it first (CORS), and `document.cookie` shows the
  session's cookies except `HttpOnly` ones.
- Selectors with `:checked`, `:disabled`, `:enabled`, `:link`, `:hover`,
  `:focus`, `:target` and the like, which used to be errors, and
  `document.fonts`.
- Custom elements: `customElements.define`, with their constructor and the
  connected, disconnected and attribute callbacks.
- Much more of what popular sites use: import maps, `import.meta.url`,
  `DOMParser`, tree walkers, `<style>` sheets that scripts add rules to (the
  rules show in screenshots), and some
  sixty classes that pages test for, such as `DocumentType` and `NodeList`.
- Skipping files from about 90 well-known ad and tracking hosts, so pages
  that use them load faster: `--block-trackers` for the program and the server,
  `BrowserConfig::block_trackers`, or `block_trackers` in a request. Off by
  default.
- Progress: `/v1/open` and `/v1/screenshot` answer line by line when asked for
  `application/x-ndjson`, with the stage a page is in and then the result.
  `Browser::with_progress` does the same in Rust, and the demo shows it.
- `Intl` and the `toLocale…` methods, in English: dates with time zones,
  numbers, currencies, plurals, lists, relative times, sorting and text
  segments. Other languages are accepted and written in English. Pages that
  used `Intl` crashed before. Also `Window` and `DOMRect`.
- Live view: `Browser::stream`, `headless-chicken stream` and
  `POST /v1/stream` keep a page running in real time and send a PNG every
  tick (`multipart/x-mixed-replace` over HTTP). The demo has a Live tab.
- `--block-private` (`FetchConfig::block_private`): refuse addresses that are
  not on the public internet, checked at connection time.
- `headless-chicken serve --live-per-day N`: seconds of live view per client
  address and day.
- `headless-chicken serve --rate-limit N`: a request budget per client address,
  with `Retry-After` and `x-ratelimit-*` headers.
- `Dockerfile` for the demo website and API in one container, with
  `headless-chicken serve --web-dir DIR` and `--client-ip-header NAME`.
- Web APIs that React, Next.js and Motion pages rely on: streams,
  `MessageChannel`, `Blob`, `File`, Web Animations, `AbortSignal.timeout`
  and `any`, live `attributes`, `compareDocumentPosition`, SVG namespaces,
  and an `IntersectionObserver` that reports elements as visible.
- Page `fetch` sends request headers and gives response bodies as streams,
  bytes or blobs. Unhandled promise rejections are reported in `js.errors`.
- Landing page for the frontend (`/`): a scroll-driven rooster head, chicken
  sounds with a mute button, copyable commands and interactive benchmark
  charts. The API demo moved to `/demo.html`.
- ES module scripts: `<script type="module">` (inline and external), static
  `import` and dynamic `import()`, loaded through the page's loader and
  counted against its load limit. `nomodule` scripts are now skipped, and
  `defer` scripts run after parsing.
- Wait options for `open`, `batch`, `screenshot` and the API: `wait_for`
  (run until a selector appears, stopping as soon as it does),
  `wait_until: load` (skip timers) and `wait_ms` (a longer virtual horizon).
  Reports say whether the selector appeared (`js.wait_for_found`).
- Automation: `Browser::session` and `Browser::run` drive a live page with
  steps (`goto`, `click`, `hover`, `type`, `fill`, `select`, `check`,
  `uncheck`, `press`, `submit`, `scroll`, `wait`, `eval`, `extract`,
  `snapshot`, `screenshot`, `back`). Links, GET and POST forms and
  `location` changes navigate; cookies persist per session. Elements are
  found by CSS or by `text=` (visible text, label, placeholder).
- `headless-chicken run` (steps as JSON), `POST /v1/run`, `/v1/sessions` endpoints and
  `headless-chicken mcp`, an MCP server exposing the steps as tools for AI agents.
- `headless-chicken-net`: `Fetcher::navigate` (form posts, `Referer`/`Origin`,
  cookies across redirects) and a bounded `CookieJar`.
- Inline event handler attributes (`onclick="…"`), `KeyboardEvent.keyCode`,
  `InputEvent.data`, `SVGElement`, `AbortController`, `FormData`,
  `TextEncoder`/`TextDecoder` (the last four load on first use).
- HTTP cache in the fetcher: `max-age` freshness and `ETag` / `Last-Modified`
  revalidation, `no-store` respected, 32 MB budget (`FetchConfig::cache_bytes`).
- Page cache keyed by a hash of the downloaded HTML: unchanged pages skip
  parsing and JavaScript (`BrowserConfig::page_cache_bytes`). Reports carry
  `cached` and `http_cached`.
- `--no-cache` CLI flag; `network_loads` in JavaScript reports.
- Repeat-visit scenario in the benchmark; load average recorded in results.
- JavaScript (`headless-chicken-js`): QuickJS sandbox with a browser-like DOM, events,
  virtual-time timers, `fetch`/XHR, external and inserted scripts, limits.
- Screenshots (`headless-chicken-render`): native viewport and full-page PNG rendering
  via Blitz; `headless-chicken screenshot`, `POST /v1/screenshot`, demo UI tab.
- Benchmarks for JavaScript-rendered pages and screenshots.

- Screenshot and live view sizes: `--mobile` (a phone's size, touch screen and
  user agent) and `--zoom`, next to `--width`, `--height` and `--scale`, in the
  CLI, the API and the demo. Page scripts now see the chosen size, and
  `matchMedia` answers width, height, orientation, pointer and hover queries.

### Changed
- The script limit counts processor time instead of time on the clock, so a
  busy computer no longer cuts pages off. A run still ends after three times
  the limit on the clock.
- Pages that share scripts, such as those of one React site, load faster in
  `serve` and `batch`: scripts of 4 KB or more stay compiled, in memory only,
  from the second time they are seen, modules included. `BrowserConfig::script_cache_bytes` sets
  the limit (32 MB), and `--no-cache` turns it off.
- Errors name external scripts by their address instead of `script-12.js`, and
  `import()` in them is relative to that address, as in browsers.
- Long tables are laid out faster: the font of a text is looked up
  once, and plain text in a cell is measured and broken into a line once.
- Screenshots take less memory: fonts are mapped, not read, so only
  the parts a page uses count.
- Long pages are laid out on several threads.
- Screenshots of long pages take about a quarter less memory: the page is laid
  out once if nothing arrived since, its text is freed before drawing, and
  short texts no longer reserve room for four lines (`vendor/parley`).
- Long pages take less memory again: cells of a table share their styles, boxes
  only keep the sizes they were measured with, and the list of nodes no longer
  grows by copying (`vendor/blitz-dom`).
- `serve` keeps a page for reuse only if that saves work: not if it has no
  scripts, and from the second visit on if they are quick. Opening many
  different pages takes less memory and is faster.
- Cached pages count with their real size, so pages that scripts build from
  little HTML no longer go over the 32 MB limit. `serve` drops what nobody
  asked for in 10 minutes; programs can call `Browser::forget_unused`.
- Pages with scripts are about a quarter faster: the browser's own JavaScript
  is compiled when the program is built, the interpreter no longer checks for
  tracing before every instruction, brackets in scripts are not read several
  times, and reports are ready before the interpreter is taken apart.
- Endless animations get fewer frames the longer they run, so pages with one
  finish instead of using up their time.
- Modules that a module imports are downloaded together instead of one after
  the other, and a page may load 256 scripts and `fetch` answers, up from 64.
- Requests to an HTTP/2 host share one connection from the start. Before, each
  file a page loaded at once from a new host opened a connection of its own.
- HTTP/2 connections that stop answering are noticed within seconds and their
  requests repeated once on a new one, instead of waiting for the timeout.
- Secure connections use `aws-lc-rs` instead of `ring`, which adds
  post-quantum key exchange where the site supports it.
- Scripts, stylesheets, fonts, images and page requests download in
  parallel, and time spent waiting for the network no longer uses up a
  page's script budget (it has its own limit, `JsConfig::network_budget`).
- Renamed the project from Feathr to Headless Chicken. The binary and crates are
  now `headless-chicken` and `headless-chicken-*`, environment variables start
  with `HEADLESS_CHICKEN_`, the screenshot header is
  `x-headless-chicken-screenshot` and the default user agent is
  `HeadlessChicken/<version>`.
- `headless-chicken-dom` tokenizes HTML with its own byte-oriented tokenizer: whole-input
  look-ahead and `memchr` scans over text, attribute values and comments
  instead of a character-at-a-time state machine. html5ever's tree builder
  still builds the tree. Differential tests check the trees match html5ever's
  on hand-picked edge cases and thousands of generated malformed documents.
  Parsing a 46 KB page takes 48% fewer instructions; a batch of 500 static
  pages takes 31% fewer.
- `headless-chicken-dom` now uses Headless Chicken's own DOM instead of `scraper`/`ego-tree`:
  nodes in one flat array linked by `u32` indexes, parser text and
  attribute values in one shared buffer, script-written values owned. No
  per-text-node allocation or atomic reference counting; 500-page batches
  peak 15% lower (57.5 → 48.9 MB). Public API unchanged.
- Page signatures hash once per page (≈6× faster); signature values differ
  from earlier versions.
- Prelude bytecode is stripped of source and debug info (162 → 41 KB).
- New `dist` build profile with full LTO.
- Networking now uses hyper + rustls directly (no reqwest): the binary links
  only libSystem on macOS, cutting ~2 ms from every start.
- `mimalloc` allocator; prelude bytecode cache; JS and render engines capped
  at the core count.

### Security
- Ports that belong to other services, such as email, are refused with
  `blocked_port`, as in browsers.
- Session cookies follow more of the rules browsers have: `SameSite`, no
  cookies for whole suffixes such as `co.uk`, the `__Secure-` and `__Host-`
  prefixes, and `Secure` cookies only from encrypted pages. `goto` and `back`
  no longer tell the next site which page was open.
- The server hangs up on clients that take more than 10 seconds to send a
  request's headers or body.
- Limits for pages that try to use up the machine they are opened on: 128 MB
  per document, 64 MB of downloads per page besides its HTML, 50 million image
  pixels and 32 MB per WOFF font in screenshots, 100 selectors and 32 MB of
  text per extraction, and a parsing budget for tags that are never closed.
  Errors are cut to 2 KB like console lines.
- Screenshots are drawn on a thread of their own, up to 512 levels deep and
  150,000 nodes. Nesting could overflow the stack and end the process.
- A `max-age` too large for a date made the request fail.

### Fixed
- Sites built with Vite, VitePress or Svelte could stay half empty. Links now
  have `relList`, and say when their file has loaded or failed, which also turns
  on stylesheets that wait for that. Texts and comments have `before`, `after`,
  `replaceWith` and `splitText`, and videos have `textTracks` and the other
  properties players read.
- Text that needs a fallback font, such as Thai or Chinese, could look a little
  different from one screenshot to the next.

- `js.errors` gives the reason and place when a promise job fails, instead of
  only saying that one did.
- Pages stopped at `console.assert`, `group`, `count`, `time` and other methods
  that `console` did not have. Animations made with Rive now play.
- Screenshots left out everything that fades or slides in with a CSS
  animation. Pages are now drawn as they look five seconds in.
- Menus and dialogs with `position: fixed` were drawn again every 512 pixels, or
  not at all when they sat at the bottom of the screen.
- The script time budget holds for slow built-in functions too. Searching,
  comparing and sorting very long strings, large typed arrays and huge
  `BigInt`s could run far past it, because QuickJS counts steps rather than
  time. It now comes from `vendor/rquickjs-sys`, a copy that counts long work
  as many steps.
- Pages stop running and rendering when nobody waits for them any more, for
  example because a client disconnected. They used to go on to the end, on top
  of the limit for pages running at once.
- One request that never got an answer held a page for up to 30 seconds. Pages
  now wait 10 seconds for the next answer (`JsConfig::request_patience`), and
  so do scripts and what a screenshot draws. `wait_for` still waits longer.
- `fetch` and `XMLHttpRequest` report requests that were given up as failed.
  Before, the page waited for them forever.
- Files written into the page as `data:` URLs work: images, backgrounds and
  style sheets in screenshots, and scripts and `fetch` in pages.
- Screenshots show CSS background images. They were never downloaded.
- Connections to the same host share one DNS lookup, and its answer is used
  for 30 seconds. Pages with many files could overwhelm a slow resolver.
- `document.implementation.createHTMLDocument` returns a new document. It used
  to return the page itself, so a test that jQuery runs could empty the page.
- `firstChild`, `nextSibling` and the like no longer list all children, which
  made walking long lists slow.
- `ReadableStream.tee()` kept writing to a branch the page had cancelled, and
  failed with "The stream is closed". Next.js sites such as leerob.com then
  showed only their error page.
- React ignored typing, checkboxes, radio buttons and focus, so its forms
  never submitted; Angular fields never became touched and were not cleared.
  Events now have a capture phase and reach `window`, focus moves with
  `blur`/`focusin`/`focusout`, clicks send pointer events, and promise jobs
  and short timers run between the events of an action.
- Next.js pages stopped before React started, silently.
- SVG icons using `currentColor` vanished when the text color was `oklch()`
  or `lab()`, as on every Tailwind 4 site.
- `z-index` content was drawn outside an `overflow: hidden` parent.
- Input and textarea placeholders are drawn in screenshots.
- `xmlns` attributes were serialized as `:xmlns`.
- Classic scripts run in sloppy mode, as in browsers.
- Screenshot cache keyed by the full post-JavaScript HTML instead of the
  visible text only (style changes returned stale screenshots), and bounded
  by bytes (`screenshot_cache_bytes`, 32 MB) instead of entry count only.
- Lint failures in the strip-rendering and screenshot-cache commits that
  broke CI.
- `headless-chicken serve` refuses requests other websites make through a
  visitor's browser, and on a loopback address requests for any other host
  name (unless a proxy option is set). Session ids come from the operating
  system's random generator.
- With `--rate-limit`, each client address has at most 3 sessions and only
  gets back plans it stored itself, and a run costs one more request for every
  ten steps. Plans are limited to 16 KB.
- Responses carry `nosniff`, framing and referrer headers, the website has a
  content security policy, and its hashed assets are cached for a year.

### Initial
- `headless-chicken-dom`: HTML5 parsing, CSS selector queries, links, visible text, tree walk.
- `headless-chicken-signature`: structural, content and similarity page signatures; bounded plan cache.
- `headless-chicken-net`: fetcher with scheme, redirect, timeout and body-size limits.
- `headless-chicken`: `Browser` with concurrent page loading and serializable reports.
- `headless-chicken-server`: JSON API (`/v1/open`, `/v1/batch`, `/v1/plans`).
- `headless-chicken-cli`: `headless-chicken open`, `headless-chicken batch`, `headless-chicken serve`.
- Demo frontend and a benchmark suite against Lightpanda and headless Chromium.
