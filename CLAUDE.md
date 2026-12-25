# brickyard

Rust code database: tree-sitter parts in SQLite FTS5, CLI + MCP (rmcp, stdio). Spec: `docs/superpowers/specs/2026-12-08-brickyard-design.md`. Decisions: `decisions.md`.

- Fast tier before push: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`.
- Bench (A1): `cargo run --release --example reindex_bench`. Recall (A2): `cargo run --release -- eval eval/labels.toml --root . --baseline eval/baseline.json`; raise `eval/baseline.json` only in a PR that shows the new run.
- No fixed caps or thresholds: derive from the run (see decisions.md).
- Devbox has no system C compiler; the tree-sitter grammars and bundled SQLite build with zig. zig cc rejects `--target=x86_64-unknown-linux-gnu` and there is no `ar`, so `~/.cargo/config.toml` `[env]` points `CC_x86_64_unknown_linux_gnu` at `~/.cargo/zigcc` (drops `--target=`, runs `zig cc -target x86_64-linux-gnu`) and `AR_x86_64_unknown_linux_gnu` at `~/.cargo/zigar` (`zig ar`). `vendor/wasmtime-c-api-impl` is upstream with its CMake step replaced; its README says how to update it. CI (ubuntu) needs none of this.
- CI is hand-written, not the contract caller of `Egoushka/ci` rust.yml: it adds the A1 bench and A2 recall ratchet steps the reusable workflow lacks (`ws repos check` reports it as a manual deviation on purpose).
