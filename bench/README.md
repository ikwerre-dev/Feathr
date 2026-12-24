# Benchmarks

Compares Headless Chicken with [Lightpanda](https://github.com/lightpanda-io/browser)
and headless Chromium on identical pages served from a local server.

```bash
make bench                                # from the repo root
node run.mjs --runs 15 --pages 500 --concurrency 32
```

The first run downloads `chrome-headless-shell` (via `@puppeteer/browsers`)
and the Lightpanda nightly into `bench/.browsers/` (gitignored). Results are
written to [RESULTS.md](RESULTS.md) and `results/latest.json`.

Files: `fixtures.mjs` (pages and server), `measure.mjs` (timing and
process-tree memory), `run.mjs` (scenarios and report).
