# Guidance for coding agents

Read `CONTRIBUTING.md` (workflow and code patterns) and
`docs/ARCHITECTURE.md` (crate layout) before changing code.

## Commands

- `make check` runs fmt, clippy with warnings as errors and all tests. It must pass.
- `cargo test -p <crate>` tests one crate.
- `make bench` compares against Lightpanda and Chromium (needs a release build and Node).

## Rules

- Keep crate boundaries: `dom` has no network code, `net` has no HTML code,
  `js` and `render` load resources only through caller-supplied loaders.
- Disk-light test runs: `cargo test --release --workspace` reuses release builds.
- Library code: no `unwrap`/`expect`, no printing, no new `unsafe` (the only
  allowed block is in `headless-chicken-js/src/prelude_cache.rs`), `thiserror`
  errors with a stable `code()` when they reach the API.
- Every untrusted input needs a limit; tree algorithms must be iterative.
- Tests use `headless-chicken-testkit`, never the public internet.
- Conventional Commits, one logical change per commit.
- Never commit or push to `main`. Branch, push, open a pull request with the
  template, and leave merging to a maintainer.
- Don't state performance numbers that you have not measured with `make bench`.
- Never add AI attribution to commits or PRs (no `Co-Authored-By: Claude` trailers, no "Generated with" lines).
