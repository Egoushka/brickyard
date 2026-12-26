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
JavaScript, Go, C#), stores every definition in SQLite with a content hash and a shape hash, and answers a plain-words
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

Not in the latest release yet: `text`, `callers`, `show NAME NAME` (several targets at once), `twins`, `check`, `references`, `languages`, `bug add`, `correlate`, `group`, `taste find`, `taste show` and `taste render`. A build from source, as in the Quickstart, has them.

Something wrong? `brickyard doctor` prints a redacted report to paste into an issue. It sends nothing anywhere.

## Quickstart

You need a Rust toolchain (1.95 or newer), a C compiler and git. This builds from source; the first build compiles the grammars and SQLite and takes a few minutes. Then brickyard indexes its own source
and answers a question about it.

```sh
git clone https://github.com/Egoushka/brickyard && cd brickyard
cargo install --locked --path .
brickyard index
brickyard find "hash the shape of a part"
brickyard dups
```

### Use it from your coding agent

`brickyard mcp` is an MCP server on stdio with 56 tools: code and design queries, checked change requests (`edit`,
`add`, `replace`, `rename`, `delete`, `move`), executable codex rules/audit/context/waivers, bug records, root-cause
groups and deterministic correlation, imported external findings, per-test failures and results, coverage and git history, shared
claims and ledger, proof-backed campaigns and board notifications, and read-only search of reference repositories. Every tool has truthful MCP annotations and rejects
unknown input fields.
This part needs an MCP client (Claude Code, Cursor and others). Point it at the repository you want answers about:

```text
{"command": "brickyard", "args": ["mcp", "--root", "/path/to/repo"]}
```

To search several repositories at once, give `--root` more than once or a manifest (`--manifest repos.toml`, or
`$BRICKYARD_MANIFEST`) that lists them with `[[repo]]` tables (`name`, `path`, `kind`, `status`; only active
`personal` and `infra` repos are read). With no `--root`, a `repos.toml` in the current directory or above it is used. A manifest whose `[workspace]` table has a `remote` is a repository itself: it is indexed too, named after that remote, without any directory a row names.
Every answer line then starts with the repo it came from, `repo:path:lines kind name signature`; `--repo NAME` keeps
one repo and `brickyard show repo:path:line` takes the same prefix.

## What it does

- **Finds parts by what they do.** `brickyard find "parse config file"` searches names, signatures, doc comments and
  paths with SQLite full-text search and prints `path:lines kind name signature`, one line per part. Say what the part
  should do and add the words its code probably uses (likely parts of its name, synonyms of the main verb and noun):
  `brickyard find "refresh git remote state when no watcher runs fetch sync poll update remote tracking"`.
- **Shows parts, lines and outlines.** `brickyard show parse_config src/main.rs:10-40 config.rs:Store.open` answers
  every target in one call; one that misses does not fail the rest. `brickyard show src/config.rs` lists every part
  and module-level constant of the file with its lines and signature. A name several parts share prints the likeliest
  one, says why and lists the others. `--ref origin/main` reads that commit without a checkout.
- **Searches literals.** `brickyard text "connection refused" RETRY_LIMIT` searches every text file git tracks or
  would add (YAML, TOML, Markdown, shell and Dockerfiles too) and prints each matching line under the part, heading or
  key around it. A long answer gives the totals per repo and file first, then the nearest lines, then the command that
  prints the rest. `--ref origin/main` searches that commit.
- **Lists callers.** `brickyard callers parse_config` prints the parts that call or use a name, each `[exact]`,
  `[by-name]`, `[by-name use]` (named without a call) or `[by-name mention]` (another language, a script, a document),
  and the files that import its module, tests apart. It reads every repo that mentions the name and ends by saying
  what it searched.
- **Reads your worktree.** `show`, `map`, `text` and `callers` run inside a linked git worktree of an indexed repo
  read that worktree, keep its index in the worktree's git directory and print the root that answered. Waivers and bug
  records stay in the main store. `--root`, `--manifest` and `--db` turn this off.
- **Maps what a repo is made of.** `brickyard map REPO` (or `repo:path/prefix`, or a path prefix) prints its modules
  (from `Cargo.toml`, `package.json`, `pyproject.toml`, `*.csproj`, `go.mod`), its units (files, and any class,
  struct or impl that holds other parts) and the `imports`, `calls` and `tests` edges between them. Each edge ends in
  `[exact]` (resolved inside one file or through an import that names one file) or `[by-name]` (several parts share
  the name, or `x.f()` where the receiver's type is unknown: a guess from names, not types). Calls never cross
  languages. A test part's call to a non-test part is also a `tests` edge. Imports of C# are not resolved yet.
- **Takes new languages as configuration.** An entry names the file extensions, a WebAssembly grammar pinned by its
  SHA-256, a tree-sitter query and a sample that proves they fit. `brickyard languages fetch kotlin` turns on one of the
  14 entries that ship with it. See [docs/guide/languages.md](docs/guide/languages.md).
- **Finds renamed-variable clones.** `brickyard dups` groups parts with the same shape hash, most duplicated lines
  first. A long answer is one page of at most 8,000 characters with the totals; `--page 2` prints the next.
- **Says what was just written twice.** `brickyard twins src/a.rs --old before.rs` takes one changed file and, for
  each function the change added, names the existing one: `is a copy of` (the same tokens) and `is a renamed copy of`
  (the same code with its own names changed) are facts; `may do the job of` is a suggestion with the share of body
  words the two have in common. It reads the index and never writes it, so it can run after every edit; a function
  added since the index was last checked is not seen, and the answer says how old that check is. It compares the
  built-in languages: a file of another, or one named as secret, is answered `not checked`, and so are candidates it
  could not compare, with their count and the reason, and a file in no repo of the store. A candidate that was
  deleted, moved or renamed since the index was written is left out, because the function is no longer there.
- **Checks a change before it lands.** `brickyard check --dir . --base origin/main --at ship` reads the diff (commits, the
  worktree and untracked files; `--head REV` for a commit) and names, for the added lines only, functions that copy an
  existing one, same-shape copies the change left untouched, and weak tests (from `agent-checks`, when it is
  installed; it is killed after 10 s, `BRICKYARD_AGENT_CHECKS_SECONDS`). It warns and never fails a build: exit 0
  checked, 3 not checked with the reason, also when the check itself goes wrong. What could not be compared is listed
  under `unchecked`, never counted as clean. Each finding is a row in the facts store that ends as fixed, waived
  (`brickyard waive ID --reason`) or ignored at `--at merge`. It does not refresh the index, so run it before the
  refresh that follows a merge. A folder under a workspace's `work/` is refused, also when `--root` names it.
- **Triages bugs from evidence.** `brickyard bug add` stores a symptom, repro and stack trace; `brickyard correlate`
  follows frames and paths to exact parts, callers, tests, duplicate siblings, open findings, imported checker findings,
  root-cause groups and grouping suggestions, regression gaps, failing tests, coverage gaps, git churn/co-change, recent
  ledger entries, failed proofs and related bugs (including bugs from another clone or worktree path). Facts are printed
  as evidence, not opaque scores. `brickyard group` records confirmed/rejected root causes without merging symptoms.
- **Stays current.** `find`, `show` and `callers` answer from the index, compare the files they name with disk, and
  leave the check of everything else to one background process; such an answer says how old the index is. A miss or a
  changed file is read before the answer, `text` reads the files themselves, and every other command refreshes first.
  Only changed files are reparsed. The index lives in `$XDG_STATE_HOME/brickyard/`, outside your working tree.
- **Keeps what cannot be rebuilt.** Test results, coverage, waivers, bugs and the ledger sit in a second database that
  no index rebuild touches: `.brickyard/facts.db` beside your `repos.toml` (ignored by git), else beside the index.
  Back up that folder; `facts.db.copy` is the whole copy a file backup can read while brickyard runs.
- **Queries taste verdicts.** `brickyard taste find "muted text"`, `brickyard taste show ID` and `brickyard taste render`
  read a ledger file you write (`--ledger`, `$BRICKYARD_TASTE_LEDGER` or `workspace/taste/taste.toml`; schema `brickyard.taste.v1`, example in [examples/taste/](examples/taste/)).
- **Measures its own recall.** `brickyard eval` scores `find` on a labelled set and exits 1 below the baseline; CI runs
  it on every change.

## Code you did not write

`brickyard references` keeps selected public repositories in a second store, apart from your own: ideas to read
when you want to see how others did something.

```sh
brickyard references add https://github.com/BurntSushi/memchr --topic "substring search"
brickyard references find "find the first occurrence of a byte in a slice"
brickyard references show memchr:src/memmem/mod.rs:185
```

Every hit ends in `[repo@commit licence]`, with a note when the licence is copyleft or not recognised: read such
code for ideas, do not copy it. The licence is the one a file declares for itself (`SPDX-License-Identifier`),
else that of the licence file nearest above the part, else `unknown`.
The code is only read, never built or run. `find` ranks by words as it does on your own code; over many
repositories the first hit is not always the best one. See the [reference](docs/guide/reference.md#references).

## What it does not do

- It searches words, not meaning: no embeddings. It reads the words inside a function and matches other forms of them,
  but a question phrased in words the code does not use can still miss.
- It does not run code, so it cannot tell that two differently shaped functions behave the same.
- It has no server process, web page or UI: the command line and the MCP server are the whole interface.
- It has parts for the six languages above and for those you [add by configuration](docs/guide/languages.md); any other
  text file is only searched as text.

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
