# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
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
