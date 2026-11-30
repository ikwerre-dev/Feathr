<div align="center">

# 🪶 Feathr

**The headless browser that weighs nothing.**

Starts in milliseconds · runs hundreds of pages in one process · remembers pages it has seen.

[![CI](https://github.com/ikwerre-dev/Feathr/actions/workflows/ci.yml/badge.svg)](https://github.com/ikwerre-dev/Feathr/actions/workflows/ci.yml)
![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)
![Status: early](https://img.shields.io/badge/status-early-orange)

</div>

Feathr is a headless browser written in Rust for AI agents, scraping and
automation. A page is an async task, not an OS process, so opening one costs
kilobytes and microseconds instead of megabytes and hundreds of milliseconds.

> **Status: early.** Feathr fetches pages, runs their JavaScript, queries and
> signs them, renders viewport or full-page screenshots, and runs many pages
> at once. Clicking, typing and form interaction come next (see the
> [roadmap](#roadmap)).

## How fast?

Measured with [`make bench`](bench/) on an Apple M4 (16 GB) against identical
pages served locally. Every result is checked before it counts. Full method,
caveats and the machine's load average: [bench/RESULTS.md](bench/RESULTS.md).
The latest run happened under load (load average ~8–11), which slows all three
browsers alike; on a quiet machine Feathr's cold start is about 6 ms.

**Cold start**: launch, load one page, extract, exit (median of 15 runs):

| | Feathr | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Static page | **6.5 ms** · 6.8 MB | 18.4 ms · 23.7 MB | 171 ms · 318 MB |
| JavaScript-rendered page | **13.1 ms** · 10 MB | 25.1 ms · 25.8 MB | 201 ms · 308 MB |

**Throughput**: 500 pages, including launch:

| | Feathr | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Static pages | **119 ms** · 55 MB | 397 ms · 406 MB | 3,961 ms · 4.7 GB |
| JavaScript-rendered pages | **171 ms** · 67 MB | 330 ms · 414 MB | 3,203 ms · 4.0 GB |

**Screenshots**: launch, load, render, write a PNG, exit (1280 px wide):

| | Feathr | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Viewport (1280×800) | **21 ms** · 33 MB | (no viewport mode) | 242 ms · 371 MB |
| Full page | **45 ms** · 41 MB | 192 ms · 31 MB¹ | 460 ms · 497 MB |

¹ Lightpanda's PNG is a layout preview without most CSS painting
(backgrounds, table layout), so it does less work than Feathr or Chromium.

**Repeat visits** through `feathr serve`, when the pages have not changed:

| | First visit | Repeat visit |
|---|---:|---:|
| Open one JS-rendered page | 9.9 ms | **1.9 ms** (5×) |
| Batch of 500 JS-rendered pages | 154 ms | **40 ms** (4×) |
| Full-page screenshot | 50 ms | **4.9 ms** (10×) |

Chromium is still the reference for compatibility: it runs everything, and
Feathr does not compute layout unless you ask for a screenshot. Memory figures
for multi-process browsers add up every process and are upper bounds.

## Features

- **Fast cold start.** About 6 ms from launch to an answer. The binary links
  only the system C library, so there is nothing else to load.
- **JavaScript.** QuickJS with a browser-like DOM: events, timers, `fetch`,
  XHR, `classList`, `dataset`, `style`, forms, `URL`, storage. Timers run on
  a virtual clock, so a page waiting 5 seconds settles in milliseconds.
  Memory, time and network limits apply to every page.
- **Screenshots.** Native layout and painting (Stylo CSS, Taffy layout,
  Vello CPU rasterizer): viewport or full page, any scale, with no browser
  process and no GPU. Pages are painted and encoded in strips, so memory
  stays flat however tall the page is.
- **One process, many pages.** Concurrent loading with a configurable limit.
  JavaScript and rendering are capped at the core count.
- **Remembers what it has done.** In `feathr serve`, an HTTP cache (ETag /
  `max-age` revalidation), a page cache keyed by a hash of the downloaded
  HTML (skips parsing and JavaScript) and a screenshot cache keyed by a hash
  of the final HTML (skips layout and paint) make repeat visits 4–10× faster.
  Each has a 32 MB budget; `--no-cache` turns them off.
- **Page signatures.** Every page gets a structural hash, a content hash and a
  similarity hash. Pages built from the same template are recognised.
- **Plan cache.** Store what an agent learned about a page type
  (selectors, steps). Feathr attaches it to every matching or similar page,
  so the agent can skip discovery.
- **Safe defaults.** http/https only, timeouts, redirect and body-size limits
  (also after decompression), sandboxed scripts, and an API that only listens
  on localhost.
- **Three ways in:** a Rust library, a CLI, and a JSON HTTP API.

## Quick start

```bash
git clone https://github.com/ikwerre-dev/Feathr.git
cd Feathr
cargo build --release
./target/release/feathr open https://example.com -s p --links
```

### CLI

```bash
feathr open <url> [-s <css>]... [--links] [--text] [--no-js]     # one page → JSON
feathr batch urls.txt -j 64 -s h1                                 # many pages → JSON lines
feathr screenshot <url> -o page.png [--full-page] [--scale 2]     # render to PNG
feathr serve --addr 127.0.0.1:7070                                # HTTP API
```

### HTTP API

```bash
curl -s localhost:7070/v1/open -H 'content-type: application/json' \
  -d '{"url":"https://example.com","selectors":["p"],"links":true}'
```

| Method | Path | Purpose |
|---|---|---|
| GET | `/health` | Liveness and version |
| POST | `/v1/open` | `{url, selectors?, links?, text?, js?}` → page report |
| POST | `/v1/batch` | `{urls[], selectors?, …}` → reports in order (max 1000) |
| POST | `/v1/plans` | `{signature, plan}`: remember a page type |
| GET | `/v1/plans/{structure}` | Read a stored plan |
| POST | `/v1/screenshot` | `{url, width?, height?, full_page?, scale?, js?}` → `image/png` |

Errors are JSON with a stable `code` (`invalid_url`, `invalid_selector`,
`timeout`, `too_large`, `not_a_document`, …).

### Rust

```rust
use feathr::{Browser, BrowserConfig, Extract, RenderOptions, ScreenshotOptions};

let browser = Browser::new(BrowserConfig::default())?;
let page = browser.open("https://example.com").await?;
println!("{:?} {}", page.document().title(), page.signature().structure);

let extract = Extract { selectors: vec!["h1".into()], ..Default::default() };
let reports = browser.report_many(urls, extract).await;

let options = ScreenshotOptions {
    render: RenderOptions { full_page: true, ..Default::default() },
    js: None,
};
let shot = browser.screenshot("https://example.com", &options).await?;
std::fs::write("page.png", &shot.png)?;
```

### Demo UI

```bash
make serve      # terminal 1: the API on 127.0.0.1:7070
make frontend   # terminal 2: http://localhost:5173
```

## Roadmap

| Milestone | Scope |
|---|---|
| **0.1** ✅ | Fetch, parse, query, signatures, plan cache, concurrency, API, CLI |
| **0.2** ✅ | JavaScript (QuickJS), DOM bindings, virtual-time event loop |
| **0.3** ✅ | Native rendering and full-page screenshots |
| 0.4 | Interaction: click, type, forms, cookies, navigation |
| 0.5 | ES modules, more Web APIs, images in more formats |
| 0.6 | CDP compatibility so Puppeteer/Playwright scripts can connect |
| 0.7 | Official TypeScript and Python SDKs |

How it is built: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Contributing

Contributions are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md), which
covers the workflow and the code patterns we follow. Please also read the
[Code of Conduct](CODE_OF_CONDUCT.md). Report security issues privately as
described in [SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option. Unless you explicitly state
otherwise, any contribution you submit is dual-licensed the same way.
