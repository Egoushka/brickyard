# Decisions

- **2026-12-08: New repo `Egoushka/brickyard`, platform Agent work.** Owner asked for the code database as a new repo with a Rust engine. D-75 (new ideas land in a platform) holds: it sits in Agent work. `ws code` (D-284/D-366) is its first consumer, not its twin; its 51-query eval becomes the P1 recall check. Name from the research report (report.md:40).
- **2026-12-08: Tree-sitter + SQLite FTS5, no LSP, no embeddings in v0.** Tree-sitter parses without building the project; LSPs need per-language servers and working environments. Embeddings wait until the lexical recall ratchet stalls.
- **2026-12-08: Store outside the repo** in `$XDG_STATE_HOME/brickyard/<blake3(root)>.db` (default `~/.local/state`): no repo pollution; `~/.cache` and `/tmp` are wiped on devbox deploy, `.local/state` is not.
- **2026-12-08: Refresh before every query.** Staleness is the failure that kills trust; a no-op refresh is a stat walk.
- **2026-12-08: No fixed caps.** `find` takes ceil(sqrt(parts)) candidates and cuts at the largest relative score drop; `dups` cuts the same way; recall bar is a ratchet on the last merged baseline; the re-index bench bar comes from the same run's no-op and per-file parse timings.
- **2026-12-08: Synthetic 10k-file repo for A1.** Deterministic and runs in CI without cloning; a real-repo timing is printed in P1 on the workspace.
- **2026-12-08: No release artefacts in v0.** The repo does not deploy; it is built from source on the devbox (`cargo install --path .`). A release workflow comes with P1 when other machines need the binary.
- **2026-12-08: A1 bar measures the write too.** The first bar (max no-op + max single-file parse) failed on GitHub CI by 0.5 ms: it left out writing the file's parts to SQLite/FTS5 and committing. The bar is now max no-op + max re-index of that same file alone in a one-file store, from the same run (#4); no slack constant.
- **2026-12-08: Score cut uses median + MAD.** `find`/`dups` cut at the largest score drop only when that drop's ratio exceeds the lower-median ratio by more than the median absolute deviation of the ratios; flat or tied scores keep everything (gate r1 found the first rule cut on ties).
- **2026-12-08: CI is hand-written,** not the `Egoushka/ci` rust.yml caller: it adds the A1 bench and A2 recall ratchet; `ws repos check` reports the deviation on purpose.
