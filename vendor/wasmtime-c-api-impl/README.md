# wasmtime-c-api-impl 48.0.12, without CMake

`Cargo.toml`, `include/` and `src/` are the crates.io release, byte for byte; `UPSTREAM.toml` records its version and
checksums. The licence is Apache-2.0 WITH LLVM-exception.

What differs from the release:

- `build.rs` is ours. Upstream's runs CMake to copy the C headers and write `conf.h`; ours does the same in Rust, because
  `cargo install` of brickyard should need only a C compiler.
- `LICENSE` comes from the `wasmtime` 48.0.12 crate. The released c-api crate names the licence but ships no file.
- `CMakeLists.txt`, `cmake/` and the other files that only the CMake build reads are left out.

The root `Cargo.toml` points `[patch.crates-io]` here. `tests/vendor.rs` fails when `wasmtime` in `Cargo.lock` moves
without this copy, or when a released file here is edited.

To update: copy `Cargo.toml`, `include/` and `src/` from the new release and `LICENSE` from the matching `wasmtime` crate.
Compare `build.rs` with upstream's `cmake/install-headers.cmake` and `include/wasmtime/conf.h.in`. Then set the three
values in `UPSTREAM.toml`; `cargo test --test vendor` prints the hash of the files. `.gitignore` names
`vendor/` to keep it out of the index, so stage changes there with `git add -f`. Drop the copy when upstream stops
calling CMake.
