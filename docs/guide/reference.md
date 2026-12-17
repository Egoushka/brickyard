---
title: "Reference"
description: "Every brickyard command, global option, output format and environment variable."
order: 4
section: "Reference"
---

## Usage

```text
brickyard [--root DIR] [--db FILE] [--no-refresh] [--ledger FILE] <command>
```

`brickyard --version` prints the version, for example `brickyard 0.1.0`.

## Global options

These work with every command.

| Option | Default | Meaning |
|---|---|---|
| `--root DIR` | `.` | The repository to index. |
| `--db FILE` | `$XDG_STATE_HOME/brickyard/<id>.db` | The store file. `<id>` is the first 16 hex characters of the BLAKE3 hash of the root path. |
| `--no-refresh` | off | Answer from the index as it is, without re-indexing first. |
| `--ledger FILE` | `workspace/taste/taste.toml` found from the current directory or above | Taste ledger file for `taste` commands. |

## Environment variables

| Variable | Meaning |
|---|---|
| `XDG_STATE_HOME` | Base directory of the default store. If unset, `$HOME/.local/state` is used. |
| `BRICKYARD_TASTE_LEDGER` | Path to the taste ledger when `--ledger` is not given. |

## Commands

### index

```bash
brickyard index
```

Re-indexes files that changed and prints one line, for example `walked 14 reparsed 14 removed 0 parts 108 in 98.8 ms`. It always refreshes, even with `--no-refresh`.

### find

```bash
brickyard find WORDS... [--kind KIND] [--lang LANG] [--limit N]
```

| Option | Meaning |
|---|---|
| `WORDS...` | What the code does, in plain words or identifiers. Words are joined into one query. |
| `--kind KIND` | Only this kind: `fn`, `method`, `class`, `struct`, `trait`, `interface`, `type`, `enum`, `impl`. |
| `--lang LANG` | Only this language: `rust`, `python`, `typescript`, `javascript`, `go`, `csharp`. |
| `--limit N` | Return exactly N results. Without it, the count is cut at the largest score drop. |

Output is one line per part: `path:start-end kind qname  signature`. If nothing matches, it prints `no match`. If the query has no searchable words (empty, or only stop words), it fails with `Error: no searchable words in ""` and exit code 1.

### show

```bash
brickyard show AT
```

`AT` is `path:line` (the smallest part that contains that line) or a name (a qualified name, a name, or the tail of a qualified name after a dot). Output is `path:start-end` followed by the part's source.

| Situation | Output |
|---|---|
| No part matches | `no part at AT` (exit code 0) |
| Several parts have that name | `N parts named AT; show one by path:line`, then their locations |
| The file changed after it was indexed | `<path> changed since the index; refresh and retry` |

### dups

```bash
brickyard dups [--all]
```

Groups parts that have the same shape, most duplicated lines first. It prints `N duplicated lines, M parts` for each group, then one line per member. Without `--all` it cuts at the largest drop; `--all` lists every group. If there are none, it prints `no same-shape parts`.

### stats

```bash
brickyard stats
```

Prints counts, for example `files 14 parts 108 (rust 91, typescript 5, python 5, go 3, csharp 3, javascript 1) db 104 KiB`.

### eval

```bash
brickyard eval LABELS [--baseline FILE] [--write-baseline]
```

Runs `find` for each case in a labels file and prints one JSON line with `cases`, `recall_cut`, `recall_depth` and `misses`. `recall_cut` is the share of cases whose expected part is inside the default cut. `recall_depth` is the share where it is inside the candidate list.

The labels file is TOML with one `[[case]]` table per case, each with a `query` and an `expect` (a qualified name or its tail):

```toml
[[case]]
query = "turn a title into a url slug"
expect = "slugify"
```

| Option | Meaning |
|---|---|
| `--baseline FILE` | Compare with a saved run. If either recall is lower, it exits 1 with `recall below baseline: cut X < Y or depth X < Y`. Otherwise it prints `ok: at or above baseline FILE`. |
| `--write-baseline` | Write this run to the baseline file. Needs `--baseline`. |

The repository's own files are [eval/labels.toml](../../eval/labels.toml) and [eval/baseline.json](../../eval/baseline.json).

### mcp

```bash
brickyard mcp --root /path/to/repo
```

Runs an MCP server on standard input and output. See [MCP server](mcp.md).

### taste

```bash
brickyard taste find [WORDS...] [--kind KIND] [--precedence P] [--scope S] [--project P] [--limit N] [--json]
brickyard taste show ID [--json]
brickyard taste render
```

Queries and renders the structured taste ledger v1 (`brickyard.taste.v1`) from the authored seed in
`workspace/taste/taste.toml`; it does not need the code index or SQLite. The schema and field meanings are in
[workspace/taste/SCHEMA.md](../../workspace/taste/SCHEMA.md).

| Option | Meaning |
|---|---|
| `WORDS...` | Words that must all appear in the entry (case-insensitive). Omit to list entries. |
| `--kind KIND` | `like`, `dislike` or `rule`. |
| `--precedence P` | `owner-verdict` or `standing-rule`. |
| `--scope S` | `global` or `project`. |
| `--project P` | Only entries for this project. |
| `--limit N` | Keep at most N matches. Without it all matches are kept, in source order. |
| `--json` | Print JSON for `find` (an array) or `show` (one object). |

`taste render` prints the markdown view with `Likes`, `Dislikes` and `Standing rules derived from the above`
sections, preserving each verdict exactly.
