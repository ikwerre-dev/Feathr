# rquickjs-sys, with a stricter time limit

A copy of [`rquickjs-sys`](https://github.com/DelSkayn/rquickjs) 0.15.0 and the
[QuickJS-ng](https://github.com/quickjs-ng/quickjs) sources in it, both under
the MIT license. Upstream asks the interrupt handler whether to stop once every
10,000 steps, however long a step takes. Here work that depends on the size of
its input counts as many steps, so a page cannot outlast its time budget. The
parser looks ahead less, and tracing is left out of the interpreter.

Modules read from bytecode load their imports when they are evaluated or
imported, not while they are read, so that modules can import each other. Modules
with import attributes are not written, because the format loses them.

Every change is marked `headless-chicken` in the source. Files for WebAssembly,
tests, documentation and rarer platforms are left out.

## Updating

Do this whenever `rquickjs` changes version in `Cargo.toml`:

1. Get the new sources with `cargo download` or from `~/.cargo/registry/src`.
2. Copy the same files over this folder and apply the marked changes again.
3. Run `cargo test -p headless-chicken-js`. `slow_builtins_respect_the_budget`
   and the tests of cached modules fail if a change is missing.
