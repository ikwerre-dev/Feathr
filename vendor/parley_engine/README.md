# parley_engine, with less memory for each text

A copy of [`parley_engine`](https://github.com/linebender/parley) 0.14.0, under the
Apache 2.0 and MIT licenses. A growing `Vec` starts with room for four items,
but most texts on a page are one run on one line. On a page with many short
texts, such as a long table, that adds up to a third of all memory. Here
`shape/shaped_text.rs` makes room for one run and one font first, and none for
glyphs, which few characters need. The lists that are empty for
most texts are `ThinVec`s, which take 8 bytes and not 24.

Every change is marked `headless-chicken` in the source. Tests, examples and the
lock file are left out.

## Updating

Do this whenever `blitz-dom` moves to another version of `parley`, together
with `vendor/blitz-dom`:

1. Copy the new `src`, `Cargo.toml` and licenses from `~/.cargo/registry/src`.
2. Apply the marked changes again, and to `parley` too.
3. Run `cargo test -p headless-chicken-render`.

If the versions do not match, Cargo warns that the patch is unused and takes
the original. Pages look the same either way; they only take more memory.
