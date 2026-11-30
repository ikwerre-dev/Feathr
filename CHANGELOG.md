# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- ES module scripts: `<script type="module">` (inline and external), static
  `import` and dynamic `import()`, loaded through the page's loader and
  counted against its load limit. `nomodule` scripts are now skipped, and
  `defer` scripts run after parsing. Bare specifiers (import maps) are not
  supported yet.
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
- `feathr run` (steps as JSON), `POST /v1/run`, `/v1/sessions` endpoints and
  `feathr mcp`, an MCP server exposing the steps as tools for AI agents.
- `feathr-net`: `Fetcher::navigate` (form posts, `Referer`/`Origin`,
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
- JavaScript (`feathr-js`): QuickJS sandbox with a browser-like DOM, events,
  virtual-time timers, `fetch`/XHR, external and inserted scripts, limits.
- Screenshots (`feathr-render`): native viewport and full-page PNG rendering
  via Blitz; `feathr screenshot`, `POST /v1/screenshot`, demo UI tab.
- Benchmarks for JavaScript-rendered pages and screenshots.

### Changed
- `feathr-dom` tokenizes HTML with its own byte-oriented tokenizer: whole-input
  look-ahead and `memchr` scans over text, attribute values and comments
  instead of a character-at-a-time state machine. html5ever's tree builder
  still builds the tree. Differential tests check the trees match html5ever's
  on hand-picked edge cases and thousands of generated malformed documents.
  Parsing a 46 KB page takes 48% fewer instructions; a batch of 500 static
  pages takes 31% fewer.
- `feathr-dom` now uses Feathr's own DOM instead of `scraper`/`ego-tree`:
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

### Fixed
- Classic scripts run in sloppy mode, as in browsers.
- Screenshot cache keyed by the full post-JavaScript HTML instead of the
  visible text only (style changes returned stale screenshots), and bounded
  by bytes (`screenshot_cache_bytes`, 32 MB) instead of entry count only.
- Lint failures in the strip-rendering and screenshot-cache commits that
  broke CI.

### Initial
- `feathr-dom`: HTML5 parsing, CSS selector queries, links, visible text, tree walk.
- `feathr-signature`: structural, content and similarity page signatures; bounded plan cache.
- `feathr-net`: fetcher with scheme, redirect, timeout and body-size limits.
- `feathr`: `Browser` with concurrent page loading and serializable reports.
- `feathr-server`: JSON API (`/v1/open`, `/v1/batch`, `/v1/plans`).
- `feathr-cli`: `feathr open`, `feathr batch`, `feathr serve`.
- Demo frontend and a benchmark suite against Lightpanda and headless Chromium.
