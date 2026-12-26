# blitz-dom, with less memory for each element

A copy of [`blitz-dom`](https://github.com/DioxusLabs/blitz) 0.3.0-beta.7, under
the Apache 2.0 license (it may also be used under the MIT license). Four things
take less memory, which halves what a long table needs together with
`vendor/parley`:

- `layout/table.rs`: cells that look the same share one style (640 bytes each).
- `layout/cache.rs`: a copy of `taffy::Cache` 0.16.1 (MIT) in which the list of
  measured sizes grows. The original has room for nine; most boxes have one or
  two.
- `config.rs`, `tree.rs`: `DocumentConfig::node_capacity` makes room for all
  nodes at once.
- `text/parley/inline.rs`: a smaller list for the boxes within a text.

And `layout/inline/layout.rs` measures plain text once, and does not break its
only line again for the same width. Tables ask for both several times.

Every change is marked `headless-chicken` in the source. Examples and the lock
file are left out.

## Updating

Do this whenever Blitz moves to another version:

1. Copy the new `src`, `assets` and `Cargo.toml` from `~/.cargo/registry/src`.
2. Apply the marked changes again. Compare `layout/cache.rs` with the `Cache` of
   the new `taffy`.
3. Update `vendor/parley` and `vendor/parley_engine` if their version changed.
4. Run `cargo test -p headless-chicken-render`, and compare some screenshots with
   those of the version before.

If the versions do not match, Cargo warns that the patch is unused and takes
the original. `node_capacity` then has to go from
`crates/headless-chicken-render/src/lib.rs`.
