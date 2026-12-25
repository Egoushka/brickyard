# wasmtime-c-api-impl 48.0.12, without CMake

An unmodified copy of the crates.io release (Apache-2.0 WITH LLVM-exception) except for `build.rs`, which lays out the C
headers itself. Upstream runs CMake for that one step, and `cargo install` of brickyard should need only a C compiler.
`Cargo.toml` at the repository root points `[patch.crates-io]` here.

To update: copy `Cargo.toml`, `LICENSE`, `include/` and `src/` from the new release and keep this `build.rs`. If
`cmake/install-headers.cmake` or the feature list in `include/wasmtime/conf.h.in` changed shape, follow it. Drop the copy
when upstream stops calling CMake. `wasmtime` itself is not copied, so its patch releases arrive through `Cargo.lock`.
