# Comparison with blood-browser

The scripts and raw data behind [/comparison](https://headless-chicken.pxxl.pro/comparison).
Both browsers open the same pages from a local server and take turns. Every
answer is checked for text that only a finished page has.

Measured on 26 December 2026 on an Apple M4 (10 cores, 16 GB, macOS 27.0):

- Headless Chicken at `2b0dc35`, release build with rustc 1.96.0
- [blood-browser](https://github.com/context-dot-dev/blood-browser) 0.1.1, the
  official macOS arm64 file, SHA-256 checked

## Reading the data

- Times are medians: of 20 runs for one page, 15 for screenshots (7 for the long
  table), 4 for many pages and 3 for the server. A warm-up run comes first.
- Memory is the peak footprint macOS reports, added up over all processes. For
  the server it is the footprint after the last round.
- `clean: false` marks results during which other programs were busy. The page
  does not use them.
- `batch-slow.json` and `serve-slow.json` are not used either. The computer
  slowed down during them, both browsers to about half their speed in the later
  tests. `batch.json` and `serve.json` are the repeat after a break.
- Ignore `cpu` for blood-browser in `serve*.json`. It replaces worker processes,
  whose time is then lost.
- The pictures are not compared, only their size and type.
- `probe/` checks 66 browser features. Both pass all of them.

## Running it again (macOS)

Set `BENCH_BIN` to a folder with `hc/headless-chicken` and
`blood/rel/blood-browser-macos-arm64`. Start `node server.mjs 8765`, then run one
at a time:

```bash
python3 cli.py text 20 text:page text:spa text:react text:heavy
python3 cli.py shot 15 shot:page shot:styled shot:react full:page
python3 cli.py long 7 shot:large
python3 batch.py batch page:200:10 spa:200:10 react:60:10 heavy:30:10
python3 serve.py serve page:16:3000 spa:16:2000 react:16:300 heavy:16:80
python3 summary.py    # writes frontend/src/comparison.json
```
