# Architecture

Headless Chicken is a headless browser built around one idea: **a page should cost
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
headless-chicken-cli ──► headless-chicken-server ──► headless-chicken ──┬──► headless-chicken-dom
                    └──► headless-chicken-cdp ─────► headless-chicken    │
                                                                        ├──► headless-chicken-net
                                                                        ├──► headless-chicken-js ──► headless-chicken-dom, headless-chicken-gl
                                                                        ├──► headless-chicken-render
                                                                        └──► headless-chicken-signature ──► headless-chicken-dom
```

| Crate              | Responsibility |
|--------------------|----------------|
| `headless-chicken-dom`       | Headless Chicken's own arena DOM (flat node array, one shared text buffer), parsed by Headless Chicken's own byte-oriented HTML tokenizer feeding html5ever's spec-compliant tree builder; CSS selectors (Servo `selectors`); serializer; iterative walks. |
| `headless-chicken-net`       | hyper + rustls client (HTTP/1.1, HTTP/2, gzip/deflate/br) with scheme, redirect, timeout and body-size limits. |
| `headless-chicken-gl`        | WebGL in software: GLSL compiler, register machine that runs sixteen pixels at a time, rasterizer. No dependencies. |
| `headless-chicken-js`        | QuickJS sandbox: DOM prelude, native bindings, virtual-time timers, limits. |
| `headless-chicken-render`    | Blitz (Stylo + Taffy + Parley + Vello CPU) layout and paint to PNG; font loading. |
| `headless-chicken-signature` | Structural hash, content hash and simhash per page; bounded `PlanCache`. |
| `headless-chicken`           | `Browser`: shared fetcher, concurrency semaphore, plan cache; `open`, `report`, `report_many`. |
| `headless-chicken-server`    | JSON API over HTTP (axum). |
| `headless-chicken-cdp`       | Chrome DevTools Protocol over WebSockets, for Puppeteer and Playwright. |
| `headless-chicken-cli`       | The `headless-chicken` binary: `open`, `batch`, `screenshot`, `run`, `serve`, `cdp`, `mcp`. |
| `headless-chicken-testkit`   | Local fixture server for tests (not published). |

## Life of a page

```
open(url)
  │  parse URL, acquire concurrency permit
  ▼
fetch ── streaming body, limits enforced ──► Response
  │  release permit
  ▼
parse ── Headless Chicken tokenizer + html5ever tree builder ──► Document (Headless Chicken arena DOM)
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
integer handle. The build script compiles
the prelude to bytecode.

Execution order follows the browser model: classic scripts in document order
(external ones loaded through the fetcher), then `DOMContentLoaded` and
`load`, then timers. Timers use a **virtual clock**: the next due timer runs
immediately and the clock jumps forward, so pages that wait settle without
waiting. Microtasks are drained after every task. Limits: heap, stack,
a budget of processor time (an interrupt handler stops runaway loops; on a busy
computer a page gets up to three times that on the clock), timer count,
virtual horizon and number of loads.

Downloads overlap: the scripts a page names start loading together before
the first one runs, and page `fetch` calls run in parallel. The page waits
for them in real time, outside its script budget but within a network one,
and the virtual clock stands still meanwhile.

Module scripts and `defer` scripts run after the parser-inserted ones, in
document order. Module names are absolute URLs, so `import "./x.js"` resolves
like in a browser; sources come through the same loader as classic scripts.

How long a page runs is the caller's choice (`Wait`): `idle` (the default)
runs timers until none are due within the horizon, `load` stops after the
`load` event, and `wait_for` stops as soon as a selector matches, which is
often well before the page is idle.

Code most pages never run lives outside the prelude, in files such as
`automation.js` (clicks, typing, form submission), `webapis.js` (`FormData`,
`AbortController`, …), `canvas.js` and `wasm.js`. Each is loaded into a page only when the page first needs it, because loading
bytecode costs time in proportion to its size.

Layout is asked for, not kept: the first script that measures an element
hands the current document to the renderer, and the answers stay valid until
the document changes. Canvas pictures, images and styles come from the same
place, through the `Painter` and layout traits that the caller supplies.

Workers are further QuickJS contexts in the page's runtime. The event loop
gives each its turn, so they share the page's thread, clock and limits.

QuickJS has no WebAssembly. `wasm.rs` validates a module and writes each
function as JavaScript when it is first called; memory is an ordinary
`ArrayBuffer`. That needs no `unsafe`, and the page's limits hold inside
WebAssembly too.

## Sessions

`headless_chicken_js::JsPage` keeps a page's interpreter alive between calls. A
`Session` owns one on a dedicated thread (QuickJS is single-threaded) and
runs steps sent over a channel: `click` dispatches the pointer events and
then does what a browser would (follow a link, submit a form, toggle a
checkbox); `type` sends key events and sets values through the prototype
setter, so frameworks that track values (React) see the change. After every
action the page settles on the virtual clock.

The page never navigates itself: link clicks, form submissions and
`location` changes are recorded, and the session loads the next document
through `Fetcher::navigate`, which posts forms, sends `Referer`/`Origin` and
keeps cookies in the session's `CookieJar`. Navigations bypass the shared
HTTP cache because their responses may be personal.

`Browser::stream` is a session whose virtual clock advances by one interval
per real interval, with a screenshot after each. A page that has not changed
reuses the last picture, and a slow page gets fewer frames, not a backlog.

`headless-chicken run`, `POST /v1/run`, the `/v1/sessions` endpoints and the MCP server
(`headless-chicken mcp`) are thin layers over `Session`.

## Developer tools

`headless-chicken-cdp` gives each page a thread that owns a `Tab`: a page kept
open whose clock is the real one. `Tab::turn` runs what is due and `Tab::rest`
sleeps until a timer, an answer from the network or a command (through
`TabControl::wake`) needs it, so an idle page uses no CPU. `inspector.js`, loaded
only into such pages, keeps the objects that clients hold and carries out the
commands that need the DOM. A `Traffic` sees every request of a tab and
may answer, change or refuse it. The hub knows connections, sessions, contexts
and pages, and passes messages between them. See [CDP.md](CDP.md).

## Rendering

`Browser::screenshot` serializes the post-JavaScript DOM and hands it to
`headless-chicken-render`. Blitz parses it, requests stylesheets, fonts and images
through a queue that Headless Chicken drains in concurrent batches, resolves style and
layout, and paints with Vello's multithreaded CPU rasterizer. Rows are
converted to RGB on a white canvas and streamed into a fast PNG encoder.

A PDF comes from the same layout. Instead of being rasterized, the drawing
commands are recorded and written as PDF ones: glyphs become fonts whose
characters map back to text, and only blurs and colour emoji are pictures. Page
breaks are moved up to the nearest gap between lines and boxes.

Fonts are read from known font files on disk instead of the OS font APIs, so
the binary links no platform frameworks and startup stays fast. Fallback
fonts for other scripts (Arabic, CJK, Hebrew, Thai, …) load only when the
page uses them.

## Caches

Four bounded caches let an agent revisit pages cheaply. They live in the
`Browser`, so they help long-lived processes (`headless-chicken serve`, the Rust
library); one-shot CLI commands keep only the HTTP and script caches.

| Cache | Key | Skips | Budget |
|---|---|---|---|
| HTTP (`headless-chicken-net`) | request URL | the download (`max-age`) or the body (`304` after `ETag`/`Last-Modified` revalidation) | 32 MB |
| Script (`headless-chicken-js`) | kind, name and full source of a script or module of 4 KB or more | compiling it, from the third time on | 32 MB of source and bytecode |
| Page (`headless-chicken`) | BLAKE3 of final URL + HTML + JS flag | parsing and JavaScript | 32 MB of DOM |
| Screenshot (`headless-chicken`) | BLAKE3 of final URL + post-JS HTML, plus render options | layout, paint, PNG encoding | 32 MB of PNG |

Correctness rules: `no-store` responses are never stored and `no-cache` ones
are always revalidated; pages whose scripts made network requests or hit the
time budget are not page-cached (their DOM may differ next time). To not fill
memory with pages a crawl opens once, pages without scripts are not page-cached
either, and those with quick scripts only from the second visit on. The
screenshot key covers the full HTML, not just the text, so style changes are
misses. External stylesheets that change behind an unchanged URL are not
detected by the screenshot cache.

All caches evict oldest-first when over budget.

## `unsafe`

`unsafe` is denied workspace-wide. The single exception is
`headless-chicken-js/src/prelude_cache.rs`, which loads two kinds of bytecode:

- what the build script compiled from the prelude in this repository, so no
  page or program start parses it;
- page scripts that this process compiled itself and kept in memory
  (`script_cache.rs`).

Bytecode from any other source must never be loaded: QuickJS trusts it, so
damaged or hostile bytecode can break out of the engine. For page scripts that
means:

- `Compiled` holds the bytes in a private field. Only its constructor, which
  takes source text, can make one, and nothing writes one to disk.
- Compiling happens in an engine of its own that has run no page code, under
  the page's limits on memory, stack and time. QuickJS does not notice when
  memory runs out while it writes bytecode, so the limit is lifted for that
  step, whose size follows from what was compiled within the limit.
- A copy is used only for the same kind of script with the same name and, byte
  for byte, the same source, so a page cannot choose what another page runs.
- Each page loads its own copy of the functions, within its memory limit.
- A saved module has only the names of its imports. Each page resolves and loads
  them itself, through its own loader and limits.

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
| **0.4** ✅ | Interaction: click, type, forms, navigation history, cookies, sessions, MCP |
| **0.5** ✅ | Import maps, more Web APIs, JPEG and PDF |
| **0.6** ✅ | CDP compatibility layer so existing Puppeteer/Playwright scripts can connect |
| **0.7** ✅ | Official SDKs (TypeScript, Python) over the native API |
| 0.8 | AVIF images, packages on npm and PyPI, Windows |
