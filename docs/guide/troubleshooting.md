---
title: "Troubleshooting"
description: "Error messages and surprising results from brickyard, with the cause and the fix for each, and how to report a problem."
order: 6
section: "Guides"
---

Each heading below is what you see. For a problem not listed here, see [Report a problem](#report-a-problem).

## cargo install fails while compiling a C file

Cause: the tree-sitter grammars and the bundled SQLite are written in C, so the build needs a C compiler.

Fix: install one (for example `build-essential` on Debian and Ubuntu, or the Xcode command line tools on macOS) and run `cargo install --path .` again. Brickyard's CI builds on Ubuntu without extra packages.

## cargo complains about edition 2024

Cause: your Rust toolchain is older than 1.95, which the WebAssembly runtime needs (edition 2024 alone needs 1.85) (see [Cargo.toml](../../Cargo.toml)). The exact message depends on the toolchain and was not verified.

Fix: update with `rustup update stable`, then build again.

## Error: root /nonexistent

The full output has a second line, `Caused by: No such file or directory (os error 2)`, and the exit code is 1.

Cause: the path given to `--root` does not exist.

Fix: pass the path of an existing directory, or run the command from inside the repository (the default root is `.`).

## Error: open PATH

Cause: the store file or its directory cannot be created or opened. The message starts with `open` and the database path.

Fix: make sure the base directory is writable (`$XDG_STATE_HOME`, or `$HOME/.local/state` when it is unset), or pass `--db FILE` with a path you can write to.

## Error: no searchable words in ""

Cause: `find` splits your query into words and drops stop words. Nothing was left, because the query was empty or held only stop words.

Fix: describe what the code does with at least one content word, such as `brickyard find "retry request"`.

## find prints "no match"

Cause: no part has a word that starts with any of your words in its name, signature, doc comment or path. Matching is by words, not by meaning, so a synonym that the code never uses will not match.

Fix: try other words for the same idea, or an identifier you expect to see. Remove `--kind` and `--lang` if you set them. Run `brickyard stats` to confirm that the languages you expect were indexed.

## find returns too few or too many results

Cause: without `--limit`, brickyard cuts the list at the largest drop in score (see [How it works](how-it-works.md#how-find-ranks-and-cuts)).

Fix: pass `--limit N` for exactly N results.

## show prints "no part at ..."

Cause: no indexed part contains that line, or no part has that name. The exit code is still 0.

Fix: use a `path:line` copied from a `find` result, or check the name. Files whose extension is not in the list in [How it works](how-it-works.md#parts) are not indexed.

## show prints "N parts named ...; show one by path:line"

Cause: the name you gave is shared by several parts.

Fix: run `brickyard show` again with one of the listed `path:line` values.

## show prints "... changed since the index; refresh and retry"

Cause: the file changed after it was indexed. This can happen with `--no-refresh`, or if the file was edited between the refresh and the read.

Fix: run `brickyard index`, then repeat the command.

## Results are missing after a file moved or the index looks wrong

Cause: the index is a file outside the repository, so it is not cleaned when you change the repo. Normally the refresh keeps it correct.

Fix: delete the store and let brickyard rebuild it. The default location is `$XDG_STATE_HOME/brickyard/` (or `$HOME/.local/state/brickyard/` when `XDG_STATE_HOME` is unset). Delete the `.db` file for your repo, or pass `--db` to use a different file, then run `brickyard index`.

## recall below baseline

The full message is `recall below baseline: cut X < Y or depth X < Y`, and the exit code is 1. It comes from `brickyard eval ... --baseline FILE`.

Cause: `find` now ranks the expected parts lower than the saved baseline did.

Fix: look at the `misses` list in the JSON line that was printed before the error. If the new result is intended, write a new baseline with `--write-baseline`.

## The MCP client shows no tools or the server exits

Cause: the client cannot run `brickyard` (it is not on the client's `PATH`), or `--root` points at a missing directory.

Fix: use the full path of the binary in `command`, and check that `brickyard mcp --root /path/to/repo` starts without printing an error. Not verified: how each client reports a server that fails to start.

## Report a problem

Open an issue at <https://github.com/Egoushka/brickyard/issues/new/choose>. Include:

- the output of `brickyard --version`,
- your operating system,
- the exact command you ran,
- the full output, including any `Caused by:` lines.
