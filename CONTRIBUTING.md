# Contributing to Headless Chicken

Thanks for helping make Headless Chicken lighter and faster. This guide covers how work
flows through the project, how to run it, and the code patterns we hold every
change to.

By participating you agree to follow our [Code of Conduct](CODE_OF_CONDUCT.md).

## Ground rules

1. **Speed and memory are features.** A change that makes Headless Chicken slower or
   heavier needs a reason, and a benchmark (see [Benchmarks](#benchmarks)).
2. **No claim without a measurement.** Performance claims in PRs, docs and
   the README must link to a reproducible benchmark run.
3. **Tests never touch the internet.** Use `headless-chicken-testkit`'s local fixture
   server.
4. **Small, focused PRs.** One logical change per PR; one logical change per
   commit.

## Getting started

Requirements: Rust stable (pinned by `rust-toolchain.toml`), Node.js 20+ (only
for the frontend demo and benchmarks).

```bash
git clone https://github.com/ikwerre-dev/headless-chicken.git
cd headless-chicken
make check        # fmt + clippy + tests; CI also looks for vulnerable packages
```

Useful targets:

| Command          | What it does                                      |
|------------------|---------------------------------------------------|
| `make check`     | Format check, clippy (warnings are errors), tests |
| `make test`      | Run all tests                                     |
| `make fmt`       | Format all Rust code                              |
| `make release`   | Build the optimized `headless-chicken` binary               |
| `make serve`     | Run the API on `127.0.0.1:7070`                   |
| `make frontend`  | Run the demo UI (needs `make serve` running)      |
| `make bench`     | Compare against Lightpanda and headless Chromium  |

## Workflow

1. **Open or pick an issue** first for anything bigger than a small fix, so
   the approach can be agreed before code is written.
2. **Branch from `main`** using a prefix:
   `feat/…`, `fix/…`, `perf/…`, `docs/…`, `refactor/…`, `test/…`, `chore/…`.
3. **Commit with [Conventional Commits](https://www.conventionalcommits.org):**
   `type(scope): summary`, e.g. `feat(dom): add closest()` or
   `perf(net): reuse connections across redirects`. Scopes match crate names
   without the `headless-chicken-` prefix (`dom`, `net`, `signature`, `server`, `cli`).
4. **Open a PR** using the template. `main` is protected, for maintainers
   too: every change goes through a pull request. These checks must pass:
   *Rust (ubuntu-latest)*, *Frontend* and *PR title*. *Rust (macos-latest)*
   also runs but does not block, because GitHub's Mac machines are often busy.
5. **Review:** a maintainer looks at every contributor's PR. Address comments
   with new commits, and resolve each conversation.
6. **Merge:** maintainers squash, so the PR title becomes the commit on `main`
   and must follow Conventional Commits. The branch is deleted, and the demo
   site deploys from `main`.
7. Add a line to `CHANGELOG.md` under *Unreleased* for user-visible changes.

## Code patterns

These are enforced by review and, where possible, by lints in `Cargo.toml`.

### Structure
- **One responsibility per crate.** `dom` knows nothing about the network;
  `net` knows nothing about HTML. The `headless-chicken` crate composes them. New
  subsystems (JS, rendering) get their own crate.
- **Dependencies point inward:** `cli → server → headless-chicken → {dom, net, js, render, signature}`.
  `render` and `js` never do networking themselves; they ask the caller.
  Never the other way.
- **Public APIs return owned, serializable data** (`ElementData`, `PageReport`)
  rather than borrowed views, so results can cross threads and the wire.

### Errors
- Libraries use `thiserror` enums with one variant per failure the caller
  can act on. Binaries may use `anyhow`.
- Every error that reaches the API has a **stable machine-readable code**
  (`Error::code()`); never make clients parse messages.
- No `unwrap()`/`expect()` in library code (clippy warns). Tests may opt out
  with `#![allow(clippy::unwrap_used)]` in the test module.

### Safety and limits
- `unsafe` is denied workspace-wide. The only exception is the audited
  bytecode compiler and loader in
  `headless-chicken-js/src/prelude_cache.rs`. Adding another needs a
  design discussion, a `SAFETY:` comment and a benchmark proving it is worth it.
- Anything that consumes untrusted input has a limit: body size, timeouts,
  redirects, batch size, cache capacity. Unbounded growth is a bug.
- Algorithms over the DOM must be iterative or depth-bounded, never
  recursive on untrusted depth.

### Async and performance
- Never hold a lock across `.await`.
- Keep CPU work per task short; long CPU work goes to `spawn_blocking`.
- Allocate once where it is easy (`with_capacity`, reuse buffers), but
  prefer clear code until a profile says otherwise.
- Logging goes through `tracing`; libraries never print.

### Style
- `cargo fmt` (config in `rustfmt.toml`) and `cargo clippy -D warnings`.
- Every public item has a doc comment saying what it does and any limits.
- Name things for what they are (`max_body_bytes`, not `limit2`).
- Tests sit next to the code in a `#[cfg(test)] mod tests`, named for the
  behavior they check (`rejects_non_http_schemes`).

## Benchmarks

Performance-sensitive PRs (`perf/…`, or anything touching `dom`, `net` or the
browser loop) must include before/after numbers from:

```bash
make bench
```

Paste the generated table from `bench/RESULTS.md` into the PR.

## Reporting bugs and requesting features

Use the issue templates. For security problems, **do not open a public
issue**; see [SECURITY.md](SECURITY.md).

## License

By contributing, you agree that your contributions are dual-licensed under
the MIT and Apache-2.0 licenses, as described in the README.
