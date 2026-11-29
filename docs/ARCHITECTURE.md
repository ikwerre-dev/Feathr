# Architecture

Feathr is a headless browser built around one idea: **a page should cost
kilobytes and microseconds, not megabytes and hundreds of milliseconds.**

## Principles

1. **One process, many pages.** A page is an async task, not an OS process.
2. **Pay only for what you use.** No layout or paint unless a screenshot is
   requested; no subresources unless they are needed.
3. **Remember what you've seen.** Page signatures let agents recognise a page
   type and reuse what they learned instead of re-discovering it.
4. **Bounded everything.** Every input from the web has a limit.

## Crates

```
feathr-cli ──► feathr-server ──► feathr ──┬──► feathr-dom
                                          ├──► feathr-net
                                          ├──► feathr-js ──► feathr-dom
                                          ├──► feathr-render
                                          └──► feathr-signature ──► feathr-dom
```

| Crate              | Responsibility |
|--------------------|----------------|
| `feathr-dom`       | HTML5 parsing into an arena tree; CSS selectors; links, visible text; iterative tree walk. |
| `feathr-net`       | hyper + rustls client (HTTP/1.1, HTTP/2, gzip/deflate/br) with scheme, redirect, timeout and body-size limits. |
| `feathr-js`        | QuickJS sandbox: DOM prelude, native bindings, virtual-time timers, limits. |
| `feathr-render`    | Blitz (Stylo + Taffy + Parley + Vello CPU) layout and paint to PNG; font loading. |
| `feathr-signature` | Structural hash, content hash and simhash per page; bounded `PlanCache`. |
| `feathr`           | `Browser`: shared fetcher, concurrency semaphore, plan cache; `open`, `report`, `report_many`. |
| `feathr-server`    | JSON API over HTTP (axum). |
| `feathr-cli`       | The `feathr` binary: `open`, `batch`, `serve`. |
| `feathr-testkit`   | Local fixture server for tests (not published). |

## Life of a page

```
open(url)
  │  parse URL, acquire concurrency permit
  ▼
fetch ── streaming body, limits enforced ──► Response
  │  release permit
  ▼
parse ── html5ever ──► Document (arena tree)
  │
  ▼  only if the page has runnable scripts (and JS is enabled)
js ── QuickJS on a blocking thread, ≤ 1 engine per core ──► mutated Document
  │
  ▼
sign ── one tree walk ──► Signature { structure, content, simhash }
  │
  ▼
report ── selectors / links / text + plan-cache lookup ──► PageReport
```

## JavaScript

Each page gets its own QuickJS runtime and context. A ~50 KB prelude builds
browser globals (`document`, element classes, events, timers, `fetch`, `URL`,
storage) on top of ~30 native functions that read and write the arena DOM by
integer handle. The prelude is compiled to bytecode once per process.

Execution order follows the browser model: classic scripts in document order
(external ones loaded through the fetcher), then `DOMContentLoaded` and
`load`, then timers. Timers use a **virtual clock**: the next due timer runs
immediately and the clock jumps forward, so pages that wait settle without
waiting. Microtasks are drained after every task. Limits: heap, stack,
wall-clock budget (an interrupt handler stops runaway loops), timer count,
virtual horizon and number of loads.

## Rendering

`Browser::screenshot` serializes the post-JavaScript DOM and hands it to
`feathr-render`. Blitz parses it, requests stylesheets, fonts and images
through a queue that Feathr drains in concurrent batches, resolves style and
layout, and paints with Vello's multithreaded CPU rasterizer. Rows are
converted to RGB on a white canvas and streamed into a fast PNG encoder.

Fonts are read from known font files on disk instead of the OS font APIs, so
the binary links no platform frameworks and startup stays fast. Fallback
fonts for other scripts (Arabic, CJK, Hebrew, Thai, …) load only when the
page uses them.

## `unsafe`

`unsafe` is denied workspace-wide. The single exception is
`feathr-js/src/prelude_cache.rs`, which loads prelude bytecode that the same
process compiled from the embedded prelude (about 2 ms saved per JavaScript
page). Bytecode from any other source must never be loaded.

## Page signatures

* **structure** hashes `(depth, tag, role)` for every element. Text and
  volatile attributes (ids, classes) are ignored, so two pages rendered from
  the same template share it.
* **content** hashes the visible text with whitespace collapsed.
* **simhash** accumulates two features per element (`tag@depth`,
  `parent>tag`) into a 64-bit locality-sensitive hash. Pages from the same
  template with a different number of list items stay within a few bits.

An agent stores whatever it learned (`selectors`, steps) with
`POST /v1/plans`; later pages with the same or a similar signature come back
with that plan attached, so the agent can skip discovery.

## Roadmap

| Milestone | Scope |
|-----------|-------|
| **0.1** ✅ | Fetch, parse, query, signatures, plan cache, concurrency, API, CLI |
| **0.2** ✅ | JavaScript: QuickJS runtime, DOM bindings, virtual-time event loop, `fetch` |
| **0.3** ✅ | Rendering: style → layout → paint (Stylo, Taffy, Vello) and full-page screenshots |
| 0.4 | Interaction: click, type, forms, navigation history, cookies |
| 0.5 | ES modules, more Web APIs, broader image format support |
| 0.6 | CDP compatibility layer so existing Puppeteer/Playwright scripts can connect |
| 0.7 | Official SDKs (TypeScript, Python) over the native API |
