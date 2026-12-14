<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/banner-dark.svg">
  <img alt="brickyard: Ask your repository whether a part that does X already exists, and get one line per match: file, lines, kind, signature." src=".github/readme/banner-light.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/Egoushka/brickyard/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Egoushka/brickyard/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="Licence: MIT" src="https://img.shields.io/badge/licence-MIT-5f5a51"></a>
</p>

Ask your repository whether a part that does X already exists, and get one line per match: file, lines, kind, signature.

Before writing a function, you or your coding agent should know whether the repository already has one. brickyard
keeps the code as a database of parts: it parses the repository with tree-sitter (Rust, Python, TypeScript,
JavaScript, Go, C#, Bash, Kotlin), stores every definition in SQLite with a content hash and a shape hash, and answers a plain-words
question with one line per part. Re-indexing after an edit reparses only the files that changed.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/demo-dark.svg">
  <img alt="Terminal recording: brickyard on its own source: index, find, show, dups" src=".github/readme/demo-light.svg">
</picture>

<sub>Recorded by <code>readme-kit record</code> running the commands in <a href=".github/readme/readme.toml">.github/readme/readme.toml</a> on this repository's own source; the output is kept in <a href=".github/readme/demo.txt">.github/readme/demo.txt</a>.</sub>

## Install

```sh
curl -fsSL https://github.com/Egoushka/brickyard/releases/latest/download/install.sh | sh
```

The script picks the build for your OS and CPU, checks its sha256 and puts `brickyard` in `~/.local/bin` (`INSTALL_DIR` changes it). First run, in any repository: `brickyard index` then `brickyard find "parse config file"`.

Something wrong? `brickyard doctor` prints a redacted report to paste into an issue. It sends nothing anywhere.

## Quickstart

You need a Rust toolchain (1.85 or newer), a C compiler and git. This builds from source; the first build compiles the grammars and SQLite and takes a few minutes. Then brickyard indexes its own source
and answers a question about it.

```sh
git clone https://github.com/Egoushka/brickyard && cd brickyard
cargo install --locked --path .
brickyard index
brickyard find "hash the shape of a part"
brickyard dups
```

### Use it from your coding agent

`brickyard mcp` is an MCP server on stdio with seven tools: `find`, `show`, `dups`, `same`, `feature`, `map` and `refresh`, each with the same text as its command. Roots are read again on every call, so a repository cloned after the server started is indexed on the next call. This part needs an MCP
client (Claude Code, Cursor and others). Point it at the repository you want answers about:

```text
{"command": "brickyard", "args": ["mcp", "--root", "/path/to/repo"]}
```

To search several repositories at once, give `--root` more than once or a manifest (`--manifest repos.toml`, or
`$BRICKYARD_MANIFEST`) that lists them with `[[repo]]` tables (`name`, `path`, `kind`, `status`; only active
`personal` and `infra` repos are read). With no `--root`, a `repos.toml` in the current directory or above it is used.
Every answer line then starts with the repo it came from, `repo:path:lines kind name signature`; `--repo NAME` keeps
one repo and `brickyard show repo:path:line` takes the same prefix.

## What it does

- **Finds parts by what they do.** `brickyard find "parse config file"` searches names, signatures, doc comments and
  paths with SQLite full-text search and prints `path:lines kind name signature`, one line per part.
- **Shows one part.** `brickyard show src/config.rs:42` or `brickyard show parse_config` prints that part's current
  source.
- **Maps what a repo is made of.** `brickyard map REPO` (or `repo:path/prefix`, or a path prefix) prints its modules
  (from `Cargo.toml`, `package.json`, `pyproject.toml`, `*.csproj`, `go.mod`), its units (files, and any class,
  struct or impl that holds other parts) and the `imports`, `calls` and `tests` edges between them. Each edge ends in
  `[exact]` (resolved inside one file or through an import that names one file) or `[by-name]` (several parts share
  the name, or `x.f()` where the receiver's type is unknown: a guess from names, not types). Calls never cross
  languages. A test part's call to a non-test part is also a `tests` edge. Imports of C# are not resolved yet.
- **Finds renamed-variable clones.** `brickyard dups [TARGET] [--repo R] [--lang L] [--across] [--all]` groups parts
  with the same shape hash. TARGET is `repo`, `repo:path/prefix` or a path prefix; a group is listed when at least one
  copy is inside it (all its copies count, wherever they are). `--across` keeps groups that span two or more repos.
  The default is one line per group (copies and how they split over repos, duplicated lines, the first two
  locations, `+N more`), cut where the running total of duplicated lines stops gaining faster than the average group
  would, and ends with one line saying how many groups and lines are not shown; `--all` lists every group,
  `--group HASH` lists the members of one.
- **Says how much a part is used.** `find` ranks by text first and by facts second, and each line ends with its facts:
  tested by, used in, copies and repos, last change. Facts from names alone read "about N". The last change comes from
  one `git log` pass per repo, re-run only when that repo's HEAD moved, and from the file's mtime where there is no git.
- **Finds every implementation of a capability.** `brickyard same price of a turn` matches any word of the query (stop
  words dropped, simple stemming, identifiers split, types and interfaces included), groups parts of the same or a
  renamed shape with the repos they live in, then lists the rest, one line per part, group or folder. Words are weighed
  by how rare they are among the matches, so a part with the rarer word comes first. The best files get a line with
  facts; the others are named by folder. It favours recall over precision and never cuts at a score drop.
- **Follows a feature.** `brickyard feature NAME` finds an entry point (HTTP route, CLI command, MCP tool, hook,
  scheduled job; C#, TypeScript/JavaScript, Python, Rust, Go, Kotlin, from a table in `src/entry.rs`) and prints the
  parts it reaches, its tests and the config files it touches. With no name it lists the features of the repo or target.
- **Indexes a whole workspace.** A `[workspace]` table in the manifest adds a root `workspace` at the manifest's
  directory. It skips the directory of every `[[repo]]` entry, whatever its kind or status, so each file is indexed
  once. Files with no extension get a language from their first line (`#!`: python, bash/sh, node).
- **Stays current.** Every command refreshes the index first; only changed files are reparsed. The index lives in
  `$XDG_STATE_HOME/brickyard/`, outside your working tree.
- **Measures its own recall.** `brickyard eval` scores `find` on a labelled set and exits 1 below the baseline; CI runs
  it on every change.

## What it does not do

- It searches words, not meaning: no embeddings. A question phrased in words the code does not use can miss.
- It does not run code, so it cannot tell that two differently shaped functions behave the same.
- It has no server process, web page or UI: the command line and the MCP server are the whole interface.
- It reads only the eight languages above; other files are skipped.

## Docs

The guide (quickstart, MCP, reference, how it works, troubleshooting) is in [docs/guide](docs/guide/index.md) and on
<https://hrabovskyi.online/projects/brickyard/docs/>. The design is in
[docs/superpowers/specs/2026-12-08-brickyard-design.md](docs/superpowers/specs/2026-12-08-brickyard-design.md).

## Help and feedback

- **Something broke or surprised you:** [open an issue](https://github.com/Egoushka/brickyard/issues/new/choose) with
  the output of `brickyard --version`, the command you ran and what it printed.
- **A security problem:** follow the security policy linked from the issue page, not a public issue.

## Licence

[MIT](LICENSE).
