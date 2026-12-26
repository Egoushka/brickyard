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

`brickyard --version` prints the version and the commit it was built from, for example `brickyard 1.0.0 (123456789abc)`.

## Global options

These work with every command.

| Option | Default | Meaning |
|---|---|---|
| `--root DIR` | `.` | The repository to index. |
| `--db FILE` | `$XDG_STATE_HOME/brickyard/<id>.db` | The store file. `<id>` is the first 16 hex characters of the BLAKE3 hash of the root path. |
| `--no-refresh` | off | Answer from the index as it is, without checking or re-indexing. |
| `--ledger FILE` | `workspace/taste/taste.toml` found from the current directory or above | Taste ledger file for `taste` commands. |

## How current an answer is

`find`, `show` and `callers` answer from the index, then compare the size and time of every file the answer names with disk. When all stand, the answer is printed with `index checked 3s ago: …` and one background process checks the rest; no command waits for it. At most one is running or being started per store, and after it an answer leaves the next one for 19 times as long as it took, counted from the asking, unless it read a change made since that refresh began. So an edit to a file the answer did not name, a module manifest or a design file among them, can wait that long, and then for the next answer to start a refresh. When a named file changed, or something asked for was not found, the changed source files are read first. A store never indexed is indexed first. With `--json` the files are always checked first, since there is no room to say otherwise. `text` reads the files themselves. Every other command, and `index`, refreshes first.

## Environment variables

| Variable | Meaning |
|---|---|
| `XDG_STATE_HOME` | Base directory of the default store. If unset, `$HOME/.local/state` is used. |
| `BRICKYARD_LANGUAGES` | File of [added languages](languages.md). Default: `brickyard-languages.toml` beside the manifest named by `--manifest` or `BRICKYARD_MANIFEST`, else `~/.config/brickyard/languages.toml`. |
| `BRICKYARD_BOARD_CMD` | Shell command `notify` runs once per new finding, for example to open an issue. It gets `BRICKYARD_FINDING_ID`, `BRICKYARD_FINDING_TITLE` and `BRICKYARD_FINDING_BODY`; the first line it prints is kept as the item's id. No default. |
| `BRICKYARD_TASTE_LEDGER` | Path to the taste ledger when `--ledger` is not given. |
| `BRICKYARD_REFERENCES` | Folder of the `references` store and clones. Default: `brickyard/references/` under the state directory. Keep it outside your repositories. |

## Commands

### index

```bash
brickyard index
```

Re-indexes files that changed and prints one line, for example `walked 14 reparsed 14 removed 0 parts 108 in 98.8 ms`. It always refreshes, even with `--no-refresh`.

Which folders are read: `--root` if given, else the `--manifest` or `BRICKYARD_MANIFEST` file, else the first `repos.toml` in the current folder or above it, else the current folder. When a `repos.toml` above your repo replaces it, `index`, `doctor` and the first answer say so and whether your repo is among those listed; `brickyard --root PATH` reads only that folder. An index with no code answers `nothing indexed` to `index`, `find` and `dups`.

### languages

```bash
brickyard languages list
brickyard languages check
brickyard languages fetch [NAME...]
```

Lists the [added languages](languages.md), tries each on its sample (exit 1 when one fails) and downloads pinned grammars.

### JSON output

`find`, `show`, `dups`, `map`, `context`, `audit`, `proof` and `design stats|find|show|map|dups|verdict` take `--json` (`text` and `callers` print text only). Exit codes stay the same and errors stay on stderr.

- A code part has `repo`, `path`, `line`, `end_line`, `kind`, `name`, `qname`, `language`, `signature`, `bytes`, `shape_hash` and `content_hash`. A design part has `level`, `value`, `doc`, `used_by` and `approved_by` instead of `end_line`, `language` and `bytes`.
- `find` and `design find` print a list of parts with `rank` (from 1) and `score`; no match is `[]`.
- `show` prints a list. `source` is set only when one part matches and its file is unchanged since the index (`stale` is `false`); a file target lists its parts without source.
- `dups` and `design dups` print groups with their `parts`; `map` prints one object per repo; `context` and `design stats` print one object; `design verdict` prints one object per repo.

### find

```bash
brickyard find WORDS... [--kind KIND] [--lang LANG] [--limit N]
```

| Option | Meaning |
|---|---|
| `WORDS...` | What the part should do, then the words its code probably uses (likely parts of its name, synonyms of the main verb and noun), for example `refresh git remote state when no watcher runs fetch sync poll update remote tracking`. Words are joined into one query. |
| `--kind KIND` | Only this kind: `fn`, `method`, `class`, `struct`, `trait`, `interface`, `type`, `enum`, `impl`. |
| `--lang LANG` | Only this language: `rust`, `python`, `typescript`, `javascript`, `go`, `csharp`. |
| `--limit N` | Return exactly N results. Without it, the count is cut at the largest score drop. |

Output is one line per part: `path:start-end kind qname  signature`. If nothing matches, it prints `no match`. If the query has no searchable words (empty, or only stop words), it fails with `Error: no searchable words in ""` and exit code 1.

### show

```bash
brickyard show AT... [--ref REF] [--findings] [--json]
```

`AT` is one of

| Form | Prints |
|---|---|
| a name (qualified, plain, the tail after a dot; `Type::member` too) | that part's source |
| `path` | a source file's outline (every part and module-level constant with lines and signature), a short other file whole, a long one by its headings or keys |
| `path:line` | the smallest part that holds the line |
| `path:from-to` | those lines |
| `path:name` | the part, heading or key of that name in that file |

`path` is `[repo:]path`, absolute, relative or the end of a path. Several `AT`, from different files, answer in one call; one that cannot be answered says why and leaves the others alone. `--ref` reads a branch, tag or commit (`origin/main`) through git, without a checkout; a path may start with the repo's own folder, and one the commit lacks answers `no file PATH at REF`. Open codex findings are not run unless `--findings` asks: the codex reads the whole repo.

| Situation | Output |
|---|---|
| No part matches | `no part at AT` (exit code 0) |
| No part has that qualified name, others have its last word | `no part is named AT; nearest:`, then the best of them |
| Several parts have that name | one's source, why it was chosen (your repo, not a test, the exact name, a definition, in a file named beside it), then `others:` with path and language. When none of these says which is meant, they are listed first, those in the language of the files named beside it ahead, and one source follows, said to be only the longest one, the first by path or the one in the language of the files named (the longest one or the first by path among those when there are several) |
| Several files match the path | `N files match AT; name one in full`, then their paths |

`brickyard map PATH` of one file prints the same outline, the file's imports and a count of its call edges.

### map

```bash
brickyard map [TARGET] [--all] [--large]
```

`map` shows the modules, files and classes of a repo and the imports, calls and tests edges between them. It prints the whole answer while it fits one page of 8,000 characters. A longer one shows the folders and files one level below the target with their counts (`brickyard map PATH` opens one). `--all` prints everything, and so does `--json`; both write as they go and can be very large (7.8 GB on 21,800 files), since a call matched by name alone links to every part of that name. Above 50 MB they print nothing, name the expected size and ask for `--large`. The MCP tool returns the same first answer, and with `page: N` page N of the whole listing.

### text

```bash
brickyard text LITERAL... [--repo NAME] [--path PATH] [-i] [--ref REF] [--all]
```

Each argument is one literal; a line holding any of them matches. Put `--` before literals that start with `-`, after the options. Every text file git tracks or would add is read, in any language, tracked files that an ignore rule matches included; binaries and ignored new files are not. A file whose name marks it as secret (`.env` and its variants except examples and templates, key files, `credentials.json`, `secrets.yaml` and the like, and their copies such as `secrets copy.yaml` or `id_rsa (1)`) is named with the matching line numbers and none of its content; `show` and `callers` do the same, also for a link that passes such a name. `text` still names the matching line of a withheld file, so a guessed value can be confirmed. A source file is not taken as secret by its name: `secrets.py` or `credentials.ts` is printed in full. Each line comes with its number under the part, heading, key, table, shell function or build stage around it, else with a few lines around it. `--ref` searches that commit instead. Without `--repo` the current directory's repo answers when it has a match, and the matches elsewhere are counted per repo.

An answer longer than 14,851 characters starts with the totals per repo and file, prints the nearest lines (your own repo first), and ends with the number left out and the command that prints it. `--all` prints every line of every repo.

### callers

```bash
brickyard callers NAME [--repo NAME] [--all]
```

`NAME` is a part, `path:line` or a module (file name, stem or path). It prints where the name is defined, the files that import that module (tests apart) and one line per part that calls or uses it: `[exact]` and `[by-name]` as `map` marks edges, `[by-name use]` for a mention without a call, `[by-name mention]` for a line in another language or in a file no parser reads (scripts, documents). Every visible repo's git-tracked and new text files that hold the name are read, whether or not the repo defines it; lines in a repo that defines its own part of the name are counted, not listed, when the caller's repo has one. The end of the answer says what was searched: ignored files and other worktrees are not. A file or folder that could not be read is listed under `could not be read:` and its repo counts as searched only in part; `text` lists the same. Under `--no-refresh` a definition in a changed file is marked instead of given line numbers. A long answer is cut as `text`'s is: totals first, then the nearest lines, then the command for the rest; `--all` prints every caller.

### Linked worktrees

`show`, `map`, `text` and `callers` run inside a linked git worktree of a repo in the store (or given an absolute path in one) answer from that worktree's files and print `root: PATH (worktree of REPO)` first (on stderr with `--json`). The index is kept in the worktree's git directory and goes away with the worktree; waivers and bug records stay in the main store. A target or `--repo` naming another repo is answered by the main store. `--root`, `--manifest` and `--db` turn this off. `find` is not affected.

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

### bug

```bash
brickyard bug add TITLE [--symptom TEXT] [--repro TEXT] [--stack FILE|-] [--repo NAME] [--path REPO_PATH] [--finding ID]...
brickyard bug list [--status open|closed|all]
brickyard bug show ID
brickyard bug close ID [--proof KEY_OR_NOTE] [--part PATH:LINE]...
```

Bug records store symptom, repro, stack trace and links to paths, findings and stack frames. `bug add` prints the new
`bug-...` ID and, when a path or stack frame was resolved, its place; every resolvable stack frame is linked even when
`--path` is also given. `bug close --proof` records the proof key or note and refuses a recorded failed proof or an
unknown proof-shaped key (the 24-hex key format; matching keys are case-insensitive and stored lowercase). `--part`
links changed parts, and stack frames from the bug are linked to their parts on close. Closing with a passing proof
updates the record and makes it visible as a historical bug when correlating the same relative path in a clone or
worktree.

### group

```bash
brickyard group create TITLE [--bug ID]... [--finding ID]...
brickyard group add ID [--bug ID]... [--finding ID]...
brickyard group label ID --status candidate|confirmed|rejected [--proof KEY_OR_NOTE]
brickyard group show ID
brickyard group list [--status candidate|confirmed|rejected|all]
```

Root-cause groups link bugs and findings without merging their symptoms. New groups start `candidate`; `group label`
records status and an optional proof key and refuses a failed proof. `bug show` and `correlate` print attached groups.

### correlate

```bash
brickyard correlate [TARGET] [--repo NAME] [--stack FILE|-]
```

`TARGET` is a bug ID, finding ID or unique prefix (any non-empty prefix; ambiguous prefixes list the matching IDs), a
stack trace file (`stack:FILE`), a repo-relative path or a path prefix. With only `--stack`, raw stack text or a trace
file is used directly. Stack/report files and existing-file targets are read only by the CLI; MCP `correlate` accepts
raw stack text and indexed bug/finding/path targets, never local file paths. Finding and path-prefix targets seed parts
for every matched file. The output lists matched stack frames, exact parts, callers, tests, regression gaps (parts no
test edge reaches), duplicate-shape siblings, open codex findings, imported findings, failing tests, coverage
notes/gaps, git churn and co-change, recent ledger entries, failed proofs for the repos touched, root-cause groups,
grouping suggestions from shared parts/findings, and related bugs sharing files/findings/parts/frames across clones and
worktrees. All matched evidence is printed with no fixed caps or thresholds, no scores and no model calls. Grouping
suggestion commands shell-quote every argument and only cite known findings.

### tests, coverage and history

```bash
brickyard tests import FILE|- [--repo NAME]
brickyard coverage import FILE|- [--repo NAME]
brickyard history refresh [--repo NAME] [--limit N]
```

`tests import` reads JUnit XML or JSON failures (`failures`/`tests` array or one test object). `coverage import` reads
LCOV (`SF:`/`DA:`) or a simple JSON map of files and lines. `history refresh` caches per-file commit counts and
co-change pairs from local git history. All three feed deterministic evidence into `correlate`.

### findings

```bash
brickyard findings import SOURCE FILE|- [--repo NAME]
brickyard findings list [--source SOURCE] [--repo NAME] [--path PATH]
```

`findings import SOURCE findings.json` reads the JSON report of another checker, named by `SOURCE` (an object with
`findings`, `warnings` and `allowed` arrays), or a raw finding array. Each finding gets a
stable `<source>-<hash>` ID derived from its source, rule, repo, path and line (plus a checker `id`/`fingerprint`/
`check_id` or an ordinal when multiple findings share a place) and retains rule, level, path, line, text, detail and
message. Re-importing updates matching findings in place even when level, text, detail or message changed.
`findings list` filters by source, repo or path prefix.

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

### references

```bash
brickyard references add SOURCE... [--topic T]... [--from TEXT]
brickyard references list [--topic T]...
brickyard references remove NAME
brickyard references update [NAME]
brickyard references find WORDS... [--kind K] [--lang L] [--repo NAME] [--topic T]... [--limit N] [--json]
brickyard references show repo:path:line|NAME [--json]
```

Code you did not write, in its own database and clone folder (`BRICKYARD_REFERENCES`). `find` never sees it; agents read it
through the MCP tools `references_find`, `references_show` and `references_list`, which change nothing.
The global options (`--root`, `--manifest`, `--db`) do not apply.

| Command | What it does |
|---|---|
| `add` | `SOURCE` is an `https://` URL or a local folder, which is indexed where it is and never written to: the top directory of a git checkout, or a folder git tracks nothing in, such as an unpacked release. A `https://github.com/OWNER/REPO` URL is downloaded as its source archive, without git or a token; other hosts are cloned shallow. `--topic` (repeatable) says what the repo is for, `--from` where you learned of it. Adding a repo again keeps one entry, merges the topics and keeps the first `--from`. Downloads run without the writers' lock; a second writer that has to wait says so. An add indexes the repos it names, and any a stopped run left unfinished. It also looks again at every folder added in place and drops a repo whose folder is gone; a clone that is still there is not looked into, so its cost does not grow with the clones the store holds. |
| `list` | Tab separated: name, source, commit, licence, parts, bytes of indexed source, topics, from. |
| `remove` | Drops the parts, and the clone if `add` made it. A checkout added in place is left as it is. |
| `update` | Brings downloaded and cloned repos to their default branch's head and reindexes changed files. It writes rows of a repo only when that repo changed, so with nothing new it writes none. An archive is downloaded only as far as its commit id when that has not changed. For a checkout added in place it only reindexes. |
| `find`, `show` | As `find` and `show` above, over references only. They do not refresh: run `update` after a checkout changes. With `list` they only read the store: they create, rebuild and repair nothing and wait for no writer. An index with nothing in it, or one another brickyard wrote with a different schema, is answered with a line saying to run `update`. A folder added in place is read as of its last `update`, and a `find` or `show` with no match says so. |

`find` lists the best part of each repository before any repository's second one, so five lines show five approaches.
`--topic` (repeatable, any of them) and `--repo` narrow it. Without `--limit` the list is cut where the repositories'
best scores fall off, and a last line says how many matching parts that left out. Under each hit stand its signature, behind `outside signature|`, then its topics and a link: github.com's page of the file at that commit, else
the file in the folder it was indexed from. `show` of a name that several repositories have lists the first of each.

Each hit ends in `[repo@commit licence]`. The commit is the checkout's `HEAD`, `unknown` for a folder without git; uncommitted edits in an in-place
checkout are indexed too. The licence is an SPDX id read from the text of the nearest licence file above the part
(named `LICENSE*`, `LICENCE*`, `COPYING*` or `UNLICENSE*`, source files aside), and `unknown` when there is none or its text is not recognised.
A file that declares `SPDX-License-Identifier` in the comments at its top has that licence for its parts; where the
folder around it says otherwise both show (`MIT by file header, folder GPL-3.0`) and the note is the stricter one's.
`README` statements are not read, and a GPL-family id read from a licence text does not say "only" or "or later". Copyleft and unknown hits carry a note: read for ideas, do not copy.

The commit of a github.com repo is the one `git archive` wrote into the archive; an archive without one is
refused. An archive is unpacked into an empty folder that replaces the old one only when complete. Unsafe paths,
links that leave the folder, hard links and device files refuse the whole archive, and it may take at most half of
the free disk space and inodes. Links inside the repo are left out, except that a linked licence file is copied.

The code is untrusted and is never built or run. git runs without hooks, submodules, LFS download or your global
configuration files (so a proxy or certificate set only there is not used; environment variables are, except URL
rewrites and a proxy that carries a user or password), over https only, and with no credential helper, askpass,
prompt or `.netrc`: a private repo cannot be added. `.brickyard-made` at the top of a clone is brickyard's own
marker; a repo's entry of that name is replaced. A clone is
stopped when it passes the same half of the free disk. github.com is fetched without git, so a credential proxy set
up for git is not on that path (see [THREAT-MODEL.md](../../THREAT-MODEL.md)).
Symlinks and unreadable files are not indexed, and `add` and `update` say how many were skipped. Hidden and
git-ignored files are skipped, as in `index`.

### taste

```bash
brickyard taste find [WORDS...] [--kind KIND] [--precedence P] [--scope S] [--project P] [--limit N] [--json]
brickyard taste show ID [--json]
brickyard taste render
```

Queries and renders a taste ledger (`brickyard.taste.v1`): a file you write yourself, named by `--ledger PATH`,
else `$BRICKYARD_TASTE_LEDGER`, else `workspace/taste/taste.toml` in the current directory or above. It does not
need the code index or SQLite. The schema and field meanings are in
[examples/taste/SCHEMA.md](../../examples/taste/SCHEMA.md).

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
