# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- JavaScript (`feathr-js`): QuickJS sandbox with a browser-like DOM, events,
  virtual-time timers, `fetch`/XHR, external and inserted scripts, limits.
- Screenshots (`feathr-render`): native viewport and full-page PNG rendering
  via Blitz; `feathr screenshot`, `POST /v1/screenshot`, demo UI tab.
- Benchmarks for JavaScript-rendered pages and screenshots.

### Changed
- Networking now uses hyper + rustls directly (no reqwest): the binary links
  only libSystem on macOS, cutting ~2 ms from every start.
- `mimalloc` allocator; prelude bytecode cache; JS and render engines capped
  at the core count.

### Fixed
- Classic scripts run in sloppy mode, as in browsers.

### Initial
- `feathr-dom`: HTML5 parsing, CSS selector queries, links, visible text, tree walk.
- `feathr-signature`: structural, content and similarity page signatures; bounded plan cache.
- `feathr-net`: fetcher with scheme, redirect, timeout and body-size limits.
- `feathr`: `Browser` with concurrent page loading and serializable reports.
- `feathr-server`: JSON API (`/v1/open`, `/v1/batch`, `/v1/plans`).
- `feathr-cli`: `feathr open`, `feathr batch`, `feathr serve`.
- Demo frontend and a benchmark suite against Lightpanda and headless Chromium.
