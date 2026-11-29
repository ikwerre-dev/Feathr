<div align="center">

# 🪶 Feathr

**The headless browser that weighs nothing.**

Starts in milliseconds · runs hundreds of pages in one process · remembers pages it has seen.

[![CI](https://github.com/ikwerre-dev/Feathr/actions/workflows/ci.yml/badge.svg)](https://github.com/ikwerre-dev/Feathr/actions/workflows/ci.yml)
![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)
![Status: early](https://img.shields.io/badge/status-0.1%20early-orange)

</div>

Feathr is a headless browser written in Rust for AI agents, scraping and
automation. A page is an async task, not an OS process, so opening one costs
kilobytes and microseconds instead of megabytes and hundreds of milliseconds.

> **Status: 0.1, early.** Feathr fetches, parses and queries pages, signs them
> and runs many of them at once. It does **not yet run JavaScript or take
> screenshots**. Those are the next milestones (see the [roadmap](#roadmap)).

## How fast?

Measured with [`make bench`](bench/) on an Apple M4 (16 GB) against identical,
self-contained ~100 KB pages served locally. Full method and caveats are in
[bench/RESULTS.md](bench/RESULTS.md).

**Cold start**: launch, load one page, extract, exit (median of 15 runs):

| | Feathr | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Time | **6.8 ms** | 17.6 ms | 136.3 ms |
| Peak memory | **9.1 MB** | 23.7 MB | 331.3 MB |

**Throughput**: 500 pages, including launch:

| | Feathr | Lightpanda | Chromium (headless shell) |
|---|---:|---:|---:|
| Time | **87 ms** | 224 ms | 2,168 ms |
| Pages / second | **5,721** | 2,233 | 231 |
| Peak memory | **52 MB** | 403 MB | 4,233 MB |

Fair warning: Lightpanda runs JavaScript, and Chromium runs JavaScript, layout
and paint. Feathr 0.1 does neither yet, which is part of why it is this light.
The benchmark will be rerun as those features land.

## Features

- **Fast cold start.** About 7 ms from launch to an answer, from an 8 MB binary.
- **One process, many pages.** Concurrent loading with a configurable limit.
- **Page signatures.** Every page gets a structural hash, a content hash and a
  similarity hash. Pages built from the same template are recognised.
- **Plan cache.** Store what an agent learned about a page type
  (selectors, steps). Feathr attaches it to every matching or similar page,
  so the agent can skip discovery.
- **Safe defaults.** http/https only, timeouts, redirect and body-size limits,
  and an API that only listens on localhost.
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
feathr open <url> [-s <css>]... [--links] [--text] [--compact]   # one page → JSON
feathr batch urls.txt -j 64 -s h1                                 # many pages → JSON lines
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
| POST | `/v1/open` | `{url, selectors?, links?, text?}` → page report |
| POST | `/v1/batch` | `{urls[], selectors?, …}` → reports in order (max 1000) |
| POST | `/v1/plans` | `{signature, plan}`: remember a page type |
| GET | `/v1/plans/{structure}` | Read a stored plan |

Errors are JSON with a stable `code` (`invalid_url`, `invalid_selector`,
`timeout`, `too_large`, `not_a_document`, …).

### Rust

```rust
use feathr::{Browser, BrowserConfig, Extract};

let browser = Browser::new(BrowserConfig::default())?;
let page = browser.open("https://example.com").await?;
println!("{:?} {}", page.document().title(), page.signature().structure);

let extract = Extract { selectors: vec!["h1".into()], ..Default::default() };
let reports = browser.report_many(urls, extract).await;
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
| 0.2 | JavaScript (QuickJS), DOM bindings, event loop |
| 0.3 | Interaction: click, type, forms, cookies, navigation |
| 0.4 | Rendering and full-page screenshots |
| 0.5 | CDP compatibility so Puppeteer/Playwright scripts can connect |
| 0.6 | Official TypeScript and Python SDKs |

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
