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
                                          └──► feathr-signature ──► feathr-dom
```

| Crate              | Responsibility |
|--------------------|----------------|
| `feathr-dom`       | HTML5 parsing into an arena tree; CSS selectors; links, visible text; iterative tree walk. |
| `feathr-net`       | Pooled HTTP/1.1 + HTTP/2 client with scheme, redirect, timeout and body-size limits. |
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
  ▼
sign ── one tree walk ──► Signature { structure, content, simhash }
  │
  ▼
report ── selectors / links / text + plan-cache lookup ──► PageReport
```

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
| 0.2 | JavaScript: QuickJS runtime, DOM bindings, event loop, timers, `fetch` |
| 0.3 | Interaction: click, type, forms, navigation history, cookies |
| 0.4 | Rendering: style → layout → paint (Stylo, Taffy, Vello) and full-page screenshots |
| 0.5 | CDP compatibility layer so existing Puppeteer/Playwright scripts can connect |
| 0.6 | Official SDKs (TypeScript, Python) over the native API |
