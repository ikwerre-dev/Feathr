<div align="center">

# 🐔 Headless Chicken

**The headless browser that weighs nothing.**

Starts in milliseconds · runs hundreds of pages in one process · remembers pages it has seen.

[![CI](https://github.com/ikwerre-dev/headless-chicken/actions/workflows/ci.yml/badge.svg)](https://github.com/ikwerre-dev/headless-chicken/actions/workflows/ci.yml)
![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)
![Status: early](https://img.shields.io/badge/status-early-orange)

<a href="https://pxxl.app"><img src="docs/images/pxxl.png" alt="Pxxl logo" width="44" height="44"></a><br>
**Running on [Pxxl](https://pxxl.app)**

</div>

Headless Chicken is a headless browser written in Rust for AI agents, scraping and
automation. A page is an async task, not an OS process, so opening one costs
kilobytes and microseconds instead of megabytes and hundreds of milliseconds.

> **Status: early.** Headless Chicken fetches pages, runs their JavaScript, queries and
> signs them, renders viewport or full-page screenshots, and runs many pages
> at once. Clicking, typing and form interaction come next (see the
> [roadmap](#roadmap)).

## How fast?

Measured with [`make bench`](bench/) on an Apple M4 (16 GB) against identical
pages served locally. Every result is checked before it counts. Full method,
caveats and the machine's load average: [bench/RESULTS.md](bench/RESULTS.md).
The latest run happened under moderate load (load average ~6–8), which slows all
three browsers alike; the ratios are the stable part.

**Cold start**: launch, load one page, extract, exit (median of 15 runs):

| | Headless Chicken | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Static page | **5.5 ms** · 6.7 MB | 17.5 ms · 23.5 MB | 149 ms · 325 MB |
| JavaScript-rendered page | **8.6 ms** · 9.5 MB | 17.6 ms · 25.6 MB | 145 ms · 325 MB |

**Throughput**: 500 pages, including launch:

| | Headless Chicken | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Static pages | **73 ms** · 48 MB | 245 ms · 403 MB | 2,315 ms · 4.9 GB |
| JavaScript-rendered pages | **114 ms** · 67 MB | 201 ms · 413 MB | 1,790 ms · 4.1 GB |

**Screenshots**: launch, load, render, write a PNG, exit (1280 px wide):

| | Headless Chicken | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Viewport (1280×800) | **24 ms** · 35 MB | (no viewport mode) | 218 ms · 370 MB |
| Full page | **50 ms** · 42 MB | 174 ms · 30 MB¹ | 406 ms · 497 MB |

¹ Lightpanda's PNG is a layout preview without most CSS painting
(backgrounds, table layout), so it does less work than Headless Chicken or Chromium.

**Repeat visits** through `headless-chicken serve`, when the pages have not changed:

| | First visit | Repeat visit |
|---|---:|---:|
| Open one JS-rendered page | 8.6 ms | **1.8 ms** (4.6×) |
| Batch of 500 JS-rendered pages | 123 ms | **31 ms** (4.0×) |
| Full-page screenshot | 35 ms | **4.6 ms** (7.4×) |

Chromium is still the reference for compatibility: it runs everything, and
Headless Chicken does not compute layout unless you ask for a screenshot. Memory figures
for multi-process browsers add up every process and are upper bounds.

## Features

- **Fast cold start.** About 6 ms from launch to an answer. The binary links
  only the system C library, so there is nothing else to load.
- **JavaScript.** QuickJS with a browser-like DOM: classic scripts and ES
  modules (`<script type="module">`, `import`, `import()`), events, timers,
  `fetch`, XHR, `classList`, `dataset`, `style`, forms, `URL`, storage.
  Timers run on a virtual clock, so a page waiting 5 seconds settles in
  milliseconds. Memory, time and network limits apply to every page.
- **Wait for what you need.** `wait_for` keeps a page running until a
  selector appears and stops the moment it does; `wait_until: load` skips
  timers entirely; `wait_ms` lets slow pages run longer (in virtual time).
- **Automation.** Drive a live page step by step: `click`, `type`, `fill`,
  `select`, `check`, `press`, `submit`, `wait`, `eval`, `extract`,
  `snapshot`, `screenshot`, `back`. Links and forms (GET and POST) navigate,
  with cookies kept for the session. Find elements by CSS or by visible text
  (`text=Sign in`).
- **Puppeteer and Playwright.** `headless-chicken cdp` serves the Chrome
  DevTools Protocol, so existing scripts can connect. What works and what does
  not: [docs/CDP.md](docs/CDP.md).
- **Data, not markup.** Pages as Markdown, clean HTML or text, tables as rows,
  and metadata (description, Open Graph, JSON-LD), from one request.
- **PDF.** Real text that can be searched and copied, links, an outline from the
  headings, and page breaks that do not cut lines in half.
- **Agents.** `headless-chicken mcp` serves the same steps as MCP tools, so Claude,
  Cursor and other agents can browse with Headless Chicken.
- **Screenshots.** Native layout and painting (Stylo CSS, Taffy layout,
  Vello CPU rasterizer): viewport or full page, any scale, with no browser
  process and no GPU. Pages are painted and encoded in strips, so memory
  stays flat however tall the page is.
- **One process, many pages.** Concurrent loading with a configurable limit.
  JavaScript and rendering are capped at the core count.
- **Remembers what it has done.** In `headless-chicken serve`, an HTTP cache (ETag /
  `max-age` revalidation), a page cache keyed by a hash of the downloaded
  HTML (skips parsing and JavaScript) and a screenshot cache keyed by a hash
  of the final HTML (skips layout and paint) make repeat visits 4–8× faster.
  Each has a 32 MB budget; `--no-cache` turns them off.
- **Page signatures.** Every page gets a structural hash, a content hash and a
  similarity hash. Pages built from the same template are recognised.
- **Plan cache.** Store what an agent learned about a page type
  (selectors, steps). Headless Chicken attaches it to every matching or similar page,
  so the agent can skip discovery.
- **Safe defaults.** http/https only, timeouts, redirect and body-size limits
  (also after decompression), sandboxed scripts, and an API that only listens
  on localhost.
- **Five ways in:** a Rust library, a CLI, a JSON HTTP API, and clients for
  [TypeScript](sdk/typescript) and [Python](sdk/python).

## Quick start

```bash
git clone https://github.com/ikwerre-dev/headless-chicken.git
cd headless-chicken
cargo build --release
./target/release/headless-chicken open https://example.com -s p --links
```

### CLI

```bash
headless-chicken open <url> [-s <css>]... [--links] [--text] [--no-js]     # one page → JSON
headless-chicken batch urls.txt -j 64 -s h1                                 # many pages → JSON lines
headless-chicken screenshot <url> -o page.png [--full-page] [--scale 2]     # render to PNG
headless-chicken markdown <url>                                           # also: html, text, links
headless-chicken open <url> --tables --metadata                             # data as JSON
headless-chicken eval <url> 'document.title'                                # run JavaScript in a page
headless-chicken pdf <url> -o page.pdf [--paper letter] [--landscape]       # save as PDF
headless-chicken screenshot <url> -o page.jpg --quality 80                  # JPEG instead of PNG
headless-chicken screenshot <url> --mobile                                # as a phone sees it
headless-chicken open <url> --text --block-trackers                         # skip ads and trackers
headless-chicken stream <url> -i 2 -d 60 -o frames                          # watch it live
headless-chicken run <url> '[{"action":"click","selector":"text=Next"}]'    # drive a page
headless-chicken serve --addr 127.0.0.1:7070                                # HTTP API
headless-chicken mcp                                                        # tools for AI agents
headless-chicken cdp                                                        # for Puppeteer and Playwright
```

`open`, `batch` and `screenshot` take `--wait-for <css>`,
`--wait-until load|idle` and `--wait-ms <ms>`.

### Automation

Steps are JSON objects tagged by `action`. Elements are found by CSS or by
visible text, a label or a placeholder (`text=…`). A step that fails stops the
run and says why (`element_not_found`, `wait_timeout`, …).

```bash
headless-chicken run https://quotes.toscrape.com/login '[
  {"action": "fill",  "selector": "#username", "text": "ada"},
  {"action": "fill",  "selector": "#password", "text": "secret"},
  {"action": "click", "selector": "text=Login"},
  {"action": "wait",  "wait_for": ".quote"},
  {"action": "extract", "selectors": [".quote .text"]},
  {"action": "screenshot", "path": "quotes.png", "full_page": true}
]'
```

| Action | Fields | Does |
|---|---|---|
| `goto` | `url`, `wait_for?`, `wait_until?`, `wait_ms?` | Load a page |
| `click` / `hover` | `selector` | Click (follows links, submits forms, toggles checkboxes) or hover |
| `type` / `fill` | `selector`, `text` | Type after the value / replace it; `\n` presses Enter |
| `select` | `selector`, `value` | Choose an option by value or text |
| `check` / `uncheck` | `selector` | Set a checkbox or radio |
| `press` | `key`, `selector?` | `Enter`, `Escape`, `ArrowDown`, … |
| `submit` | `selector` | Submit the form an element is in |
| `scroll` | | Fire `scroll` events |
| `wait` | `wait_for?`, `wait_ms?` | Keep the page running |
| `eval` | `script` | Run JavaScript, return its value as JSON |
| `extract` | `selectors?`, `links?`, `text?` | Read data |
| `snapshot` | | List links, buttons and fields with selectors |
| `screenshot` | `width?`, `height?`, `full_page?`, `scale?`, `zoom?`, `path?` | Render a PNG |
| `back` | | Previous page |

To let an agent browse, register the MCP server, for example with Claude Code:

```bash
claude mcp add headless-chicken -- /path/to/headless-chicken mcp
```

#### Screenshot sizes

`screenshot` and `stream` take the same size options in the CLI, the API and
the Rust `RenderOptions`:

| Option | Default | What it does |
|---|---|---|
| `width`, `height` | 1280 × 800 | Size of the window in CSS pixels |
| `scale` | 1 | Sharpness: 2 gives twice as many pixels in each direction, with the same layout |
| `zoom` | 1 | Page zoom: 1.5 makes everything 150% as big, in a picture of the same size |
| `mobile` | off | Loads the page as a phone: 390 × 844 at scale 2 unless given, a touch screen and a mobile user agent |

Page scripts see the chosen size (`innerWidth`, `matchMedia`,
`devicePixelRatio`). A `screenshot` step in a session resizes only the picture:
the page's scripts have already run.

#### Ads and trackers

`--block-trackers` skips files from about 90 well-known hosts that only serve
ads or watch visitors, so pages that use them load faster. It is off unless you
ask, because a few pages wait for those files. API requests to `open`, `batch`,
`screenshot` and `stream` can set `"block_trackers": true` themselves.

#### Proxies

`--proxy URL` sends requests through an `http://`, `https://` or `socks5://`
proxy, with `name:password@` in the address if it needs one. `--no-proxy
localhost,example.com` lists what to reach directly. A proxy decides itself
which addresses it connects to, so it cannot be combined with
`--block-private`.

### HTTP API

```bash
curl -s localhost:7070/v1/open -H 'content-type: application/json' \
  -d '{"url":"https://example.com","selectors":["p"],"links":true}'
```

| Method | Path | Purpose |
|---|---|---|
| GET | `/health` | Liveness and version |
| POST | `/v1/open` | `{url, selectors?, links?, text?, html?, markdown?, tables?, metadata?, js?}` → page report |
| POST | `/v1/batch` | `{urls[], selectors?, …}` → reports in order (max 1000) |
| POST | `/v1/plans` | `{signature, plan}`: remember a page type |
| GET | `/v1/plans/{structure}` | Read a stored plan |
| POST | `/v1/screenshot` | `{url, width?, height?, full_page?, scale?, zoom?, mobile?, format?, quality?, js?}` → `image/png`, or `image/jpeg` with `"format": "jpeg"` |
| POST | `/v1/pdf` | `{url, paper?, size?, landscape?, margin?, width?, js?}` → `application/pdf` |
| POST | `/v1/stream` | `{url, interval_ms?, duration_ms?, width?, …}` → a live view, one PNG per tick (`multipart/x-mixed-replace`; max 8 at once, 10 minutes each) |
| POST | `/v1/run` | `{url, steps[], wait_for?, …}` → one result per step; screenshots as `png_base64` |
| POST | `/v1/sessions` | `{url?, wait_for?, …}` → `{id}`: a live page (max 16, ended after 10 idle minutes) |
| POST | `/v1/sessions/{id}/steps` | One step → its result |
| DELETE | `/v1/sessions/{id}` | End a session |

`headless-chicken serve --rate-limit 30` allows each client address 30 requests a
minute (a batch counts once per URL, a live view as five) and answers `429` with
`Retry-After` past that. Add `--trust-proxy` behind a reverse proxy.
`--live-per-day 30` gives each address 30 seconds of live view a day.
`--token` (or `HEADLESS_CHICKEN_TOKEN`) asks for `Authorization: Bearer …` on
every request except `/health` and the website.
`--block-private` keeps callers out of localhost, your network and cloud
metadata; a public server needs it.

The `Dockerfile` runs the demo website and the API together (`--web-dir`), with
those limits on. On [Pxxl](https://pxxl.app), deploy the repository as it is and
set `CLIENT_IP_HEADER=X-Pxxl-Client-IP`, so limits count each visitor and not
the proxy. `RATE_LIMIT`, `LIVE_PER_DAY` and `CONCURRENCY` change the defaults.

`/v1/open`, `/v1/batch` and `/v1/screenshot` also take `wait_for`,
`wait_until` (`load` or `idle`) and `wait_ms`.

With `Accept: application/x-ndjson`, `/v1/open` and `/v1/screenshot` answer one
JSON object per line: `{"stage": "loading"}`, `running` and `drawing` as the page
gets there, then `{"result": …}` or `{"error": …}`. The screenshot is in
`png_base64`.

Errors are JSON with a stable `code` (`invalid_url`, `invalid_selector`,
`timeout`, `too_large`, `not_a_document`, …).

### TypeScript and Python

```ts
import { launch } from "headless-chicken";

const browser = await launch(); // or connect("http://127.0.0.1:7070")
console.log((await browser.open("https://example.com", { markdown: true })).markdown);
await browser.close();
```

```python
from headless_chicken import launch

with launch() as browser:
    print(browser.open("https://example.com", markdown=True)["markdown"])
```

Both start the program for you or connect to a running server, and neither has
dependencies. They are not on npm or PyPI yet: see
[sdk/typescript](sdk/typescript) and [sdk/python](sdk/python).

### Rust

```rust
use headless_chicken::{Browser, BrowserConfig, Extract, RenderOptions, ScreenshotOptions, Step, Wait};

let browser = Browser::new(BrowserConfig::default())?;
let page = browser.open("https://example.com").await?;
println!("{:?} {}", page.document().title(), page.signature().structure);

let extract = Extract { selectors: vec!["h1".into()], ..Default::default() };
let reports = browser.report_many(urls, extract).await;

let options = ScreenshotOptions {
    render: RenderOptions { full_page: true, ..Default::default() },
    ..Default::default()
};
let shot = browser.screenshot("https://example.com", &options).await?;
std::fs::write("page.png", &shot.png)?;

// Drive a live page.
let session = browser.session()?;
session.step(Step::Goto { url: "https://example.com".into(), wait: Wait::default() }).await;
let clicked = session.step(Step::Click { selector: "text=More information".into() }).await;
println!("{} {}", clicked.ok, clicked.url);
```

### Demo UI

```bash
make serve      # terminal 1: the API on 127.0.0.1:7070
make frontend   # terminal 2: http://localhost:5173 (demo: /demo.html)
```

## Roadmap

| Milestone | Scope |
|---|---|
| **0.1** ✅ | Fetch, parse, query, signatures, plan cache, concurrency, API, CLI |
| **0.2** ✅ | JavaScript (QuickJS), DOM bindings, virtual-time event loop |
| **0.3** ✅ | Native rendering and full-page screenshots |
| **0.4** ✅ | Interaction: click, type, forms, cookies, navigation, sessions, MCP |
| **0.5** ✅ | Import maps, more Web APIs, JPEG and PDF |
| **0.6** ✅ | CDP compatibility so Puppeteer/Playwright scripts can connect |
| **0.7** ✅ | Official TypeScript and Python SDKs |
| 0.8 | AVIF images, packages on npm and PyPI, Windows |

How it is built: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
Puppeteer and Playwright: [docs/CDP.md](docs/CDP.md).

## Contributing

Contributions are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md), which
covers the workflow and the code patterns we follow. Please also read the
[Code of Conduct](CODE_OF_CONDUCT.md). Report security issues privately as
described in [SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option. Unless you explicitly state
otherwise, any contribution you submit is dual-licensed the same way.
