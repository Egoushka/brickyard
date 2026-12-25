---
title: "How it works"
description: "What a part is, how the index is stored and refreshed, how find ranks and cuts results, and what the two hashes are for."
order: 3
section: "Concepts"
---

## Parts

Brickyard walks the repository and parses each source file with tree-sitter. Every definition becomes a part with a path, a line range, a kind, a qualified name, a signature and its doc comment. The kinds are `fn`, `method`, `class`, `struct`, `trait`, `interface`, `type`, `enum` and `impl`. [Added languages](languages.md) bring their own kinds. A text file without a parser has no parts, but `text` searches it.

These file extensions are read:

| Language | Extensions |
|---|---|
| Rust | `rs` |
| Python | `py`, `pyi` |
| TypeScript | `ts`, `mts`, `cts`, `tsx` |
| JavaScript | `js`, `mjs`, `cjs`, `jsx` |
| Go | `go` |
| C# | `cs` |

The walk uses the defaults of the Rust `ignore` crate, which skips hidden files and honours `.gitignore` files. This was not tested separately for this page.

## The store

The index is a SQLite database with a full-text (FTS5) index over names, signatures, doc comments and paths. It lives outside your repository, so nothing is added to your working tree.

- Default path: `$XDG_STATE_HOME/brickyard/<id>.db`, where `<id>` is the first 16 hex characters of the BLAKE3 hash of the root path.
- If `XDG_STATE_HOME` is not set, the base is `$HOME/.local/state`.
- `--db FILE` overrides the path.

Deleting the file resets the index. The next command builds it again.

## Refresh

Before every answer brickyard refreshes the index. A refresh with no changes is a walk over file metadata. Only files whose modification time or size changed are read again, and a changed file is re-parsed only if its content hash changed. `--no-refresh` skips this step. `brickyard index` does only the refresh and prints the counts.

## Two hashes

Each part carries a content hash and a shape hash. The content hash is of the part's text. The shape hash is the same part with identifiers and literals renamed away, so two functions that differ only in variable names or constants share a shape hash. `dups` groups parts by shape hash.

## How find ranks and cuts

`find` splits your words (and identifiers such as `parseConfig`) into words, drops stop words, and matches each word as a prefix, joined with OR, over the full-text index. Results are scored.

Without `--limit`, brickyard picks the number of results from the scores. It takes the top ceil(sqrt(parts)) candidates and cuts at the largest drop in score, but only when that drop stands out beyond the median plus the median absolute deviation of the drops. If the scores are flat or tied, it keeps all candidates. `dups` cuts the same way, and `dups --all` skips the cut. The reasons are in [decisions.md](../../decisions.md): the project avoids fixed caps.

## Measuring recall

`brickyard eval` runs `find` over a labelled set of queries and reports how often the expected part appears. The repository's own set is [eval/labels.toml](../../eval/labels.toml) and its baseline is [eval/baseline.json](../../eval/baseline.json). See [Reference](reference.md#eval).
