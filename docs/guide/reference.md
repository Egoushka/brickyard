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

Test results, coverage, waivers, bugs and the ledger sit in a second database that
no index rebuild touches: `.brickyard/facts.db` beside your `repos.toml` (ignored by git), else beside the index.
Back up that folder; `facts.db.copy` is the whole copy a file backup can read while brickyard runs.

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

Output is one line per part: `path:start-end kind qname  signature`, then ` | ` and its facts: tested by, used in, copies and repos, last change. Inside a tier of close text scores, tested and used parts come first. If nothing matches, it prints `no match`. If the query has no searchable words (empty, or only stop words), it fails with `Error: no searchable words in ""` and exit code 1.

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
brickyard dups [TARGET] [--repo REPO] [--lang LANG] [--across] [--all] [--group GROUP]
```

Groups parts that have the same shape, most duplicated lines first. It prints `N duplicated lines, M parts` for each group, then one line per member. Without `--all` it cuts at the largest drop; `--all` lists every group. If there are none, it prints `no same-shape parts`. `TARGET` is `repo`, `repo:path/prefix` or a path prefix and keeps groups with a copy there; every copy of such a group is still listed. `--repo` and `--lang` narrow the scope, `--across` keeps groups whose copies sit in two or more repos, and `--group HASH` lists one group's members.

### same

```bash
brickyard same WORDS... [--repo REPO] [--lang LANG]
```

Matches any query word after stop words, simple stemming and identifier splitting, and prints every implementation of a capability across repos. Parts of the same or a renamed shape become one line naming their repos and part names; remaining parts are listed with facts, and parts matching only by path are grouped by folder. Nothing is cut by score.

### feature

```bash
brickyard feature [NAME...] [--target TARGET]
```

Starts at an entry point (HTTP route, CLI command, MCP tool, hook, scheduled job) and prints the parts its handlers reach, through exact then by-name calls, the tests that reach them, and the config files they touch. With no name it lists the entry points of the target or workspace.

### twins

`brickyard twins src/a.rs --old before.rs` takes one changed file and, for
each function the change added, names the existing one: `is a copy of` (the same tokens) and `is a renamed copy of`
(the same code with its own names changed) are facts; `may do the job of` is a suggestion with the share of body
words the two have in common. It reads the index and never writes it, so it can run after every edit; a function
added since the index was last checked is not seen, and the answer says how old that check is. It compares the
built-in languages: a file of another, or one named as secret, is answered `not checked`, and so are candidates it
could not compare, with their count and the reason, and a file in no repo of the store. A candidate that was
deleted, moved or renamed since the index was written is left out, because the function is no longer there.

### check

`brickyard check --dir . --base origin/main --at ship` reads the diff (commits, the
worktree and untracked files; `--head REV` for a commit) and names, for the added lines only, functions that copy an
existing one, same-shape copies the change left untouched, and weak tests (from `agent-checks`, when it is
installed; it is killed after 10 s, `BRICKYARD_AGENT_CHECKS_SECONDS`). It warns and never fails a build: exit 0
checked, 3 not checked with the reason, also when the check itself goes wrong. What could not be compared is listed
under `unchecked`, never counted as clean. Each finding is a row in the facts store that ends as fixed, waived
(`brickyard waive ID --reason`) or ignored at `--at merge`. It does not refresh the index, so run it before the
refresh that follows a merge. A folder under a workspace's `work/` is refused, also when `--root` names it.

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
brickyard references eval FILE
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
| `eval` | Counts, per half of a labelled question set such as `eval/references.toml`, the questions with a listed answer in the first five. It only reads the store. |

`find` lists the best part of each repository before any repository's second one, so five lines show five approaches.
`--topic` (repeatable, any of them) and `--repo` narrow it. Without `--limit` the list is cut where the repositories'
best scores fall off, though never below the square root (rounded up) of the number of scores compared, and a last line
says how many matching parts that left out. A part under `vendor/`, `third_party/` or `node_modules/` is a copy of
another project: it ranks behind a like part of the repo's own, takes none of that part's turns and says `copy of NAME`.
A part that lacks some of the words asked for names them after `missing:`.
Under each hit stand its signature, behind `outside signature|`, then its topics and a link: github.com's page of the file at that commit, else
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

### take

```bash
brickyard take PART... --into DIR [--dry-run] [--copy | --depend] [--allow-copyleft] [--allow-unresolved] [--without NAME]... [--no-tests] [--json]
brickyard references take PART... --into DIR ...
```

Copies a part and what it needs into another project of the same language: the helpers, types and constants it uses, its
imports rewritten for the new place, the external packages it needs with the versions the source states (added to the
target's manifest), the tests that reach it and the licence and notice texts. `PART` is a name, `repo:name` or
`repo:path:line`; a name that several parts have is an error that lists them. `DIR` may be empty or not exist yet.

The code lands under `taken/` in the target, tests under `tests/`, licence texts under `licences/`, and
`brickyard-origins.toml` records the repository, commit, path, source hash and licence of every file. Taking again renews
what the record owns. A file that `take` did not write, or that was edited after it wrote it, stops the whole take: it
writes nothing until every check has passed. The manifest and the module list of the target are edited instead: the
answer lists each line added or removed under `edit:`, and one that does not parse stops the take. Files are written
beside their places and renamed, so an interrupted take is finished by running it again. Nothing from the source is
built or run.

| Rule | What happens |
|---|---|
| A name that cannot be resolved | Refused, with its place and the reason; it is never guessed. With `--allow-unresolved` the piece is written and the name listed as `unresolved`. A name cut with `--without` is listed, not refused. |
| No licence, or a text that is not recognised | Refused, with the reason. |
| Copyleft | Refused without `--allow-copyleft`; with it, the report says so. |
| Your own part, in a package others can depend on | Refused until you choose: `--copy` (a second copy) or `--depend` (writes the dependency and the record, no code). |
| Target in another language | Prints a porting brief (part, needs, tests, packages) and writes nothing. |
| A large piece | `cut:` lines name the helpers whose removal (`--without`) drops the most. |

`--dry-run` prints the full list and writes nothing. Rust, Python, TypeScript and JavaScript have closure rules; other
languages are refused with that answer. Code from `references take` is someone else's: read it before you run it.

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

<!-- commands: written by .github/reference.sh from --help, do not edit -->

## Every command

Each also takes the options of `brickyard` itself:

```text
Options:
      --root <ROOT>          Repo to index; repeat it to search several repos in one store. Default: a `repos.toml` in the current directory or above it, else the current directory
      --manifest <MANIFEST>  Index many repos in one store: a `repos.toml` (or $BRICKYARD_MANIFEST) whose `[[repo]]` entries give `name`, `path`, `status` and `kind = "personal"` or `"infra"`; archived ones are left out
      --db <DB>              Store file (default: $XDG_STATE_HOME/brickyard/<root hash>.db)
      --no-refresh           Skip the refresh before answering
  -h, --help                 Print help
  -V, --version              Print version
```

### `brickyard index`

```text
Re-index changed files and print what changed

Usage: brickyard index [OPTIONS]
```

### `brickyard find`

```text
Find parts by what they do

Usage: brickyard find [OPTIONS] [WORDS]...

Arguments:
  [WORDS]...  What the part should do, then the words its code probably uses (likely parts of its name, synonyms of the main verb and noun): "refresh git remote state when no watcher runs fetch sync poll update remote tracking"

Options:
      --kind <KIND>          Only parts of this kind: fn, method, class, struct and the like
      --lang <LANG>          Only this language, as `stats` names it: rust, python, go and so on
      --repo <REPO>          Only this repo (workspace store)
      --limit <LIMIT>        Exact result count; default cuts at the largest score drop
      --json                 Print JSON instead of text
```

### `brickyard text`

```text
Lines holding any of the literals, under the part around each: one call for a chain of greps

Usage: brickyard text [OPTIONS] <LITERALS>...

Arguments:
  <LITERALS>...  Each argument is one literal; give alternatives as separate arguments, and put `--` before ones that start with `-`

Options:
      --repo <REPO>          Only this repo; without it the current directory's repo answers when it has a match
      --path <PATH>          Only this file, directory or file name
  -i, --ignore-case          Match upper and lower case alike
      --all                  Print every matching line, of every repo
      --ref <REF>            Search this commit (a branch, `origin/main`, a tag, a hash) without checking it out
```

### `brickyard callers`

```text
Parts that call or use a name (exact or by-name, as `map` marks them) and the files that import its module

Usage: brickyard callers [OPTIONS] <NAME>

Arguments:
  <NAME>  A part, `path:line`, or a module (file name, stem or path)

Options:
      --repo <REPO>          Only this repo; without it the current directory's repo answers when it defines the name
      --all                  Print every caller
```

### `brickyard show`

```text
Print parts, files and line ranges, several in one call: a part's name, `path`, `path:line`, `path:from-to` or `path:name`. A source file shows its outline; a name several parts share shows the likeliest

Usage: brickyard show [OPTIONS] <AT>...

Arguments:
  <AT>...  What to print: a name, `path`, `path:line`, `path:from-to` or `path:name`, several at once

Options:
      --findings             Run the codex over a printed part's file and list what it finds; reads the whole repo
      --ref <REF>            Read this commit (a branch, `origin/main`, a tag, a hash) without checking it out
      --json                 Print JSON instead of text
```

### `brickyard dups`

```text
Same-shape parts, most duplicated lines first

Usage: brickyard dups [OPTIONS] [TARGET]

Arguments:
  [TARGET]  `repo`, `repo:path/prefix` or a path prefix: only groups with a copy there

Options:
      --repo <REPO>          Only groups with a copy in this repo
      --lang <LANG>          Only copies in this language
      --across               Only groups whose copies sit in two or more repos
      --all                  Print every group, not one page of them
      --group <GROUP>        The members of the group whose shape hash starts with this prefix (see --json)
      --page <PAGE>          Which page of a long answer to print [default: 1]
      --json                 Print every group as JSON instead of one page of text
```

### `brickyard same`

```text
Every implementation of a capability across repos, grouped by shape, with facts. Favours recall: any query word matches, nothing is cut by score

Usage: brickyard same [OPTIONS] [WORDS]...

Arguments:
  [WORDS]...  What the capability does, in plain words: any word matches after stemming and splitting identifiers

Options:
      --repo <REPO>          Only parts in this repo
      --lang <LANG>          Only parts in this language
```

### `brickyard feature`

```text
Everything one entry point (route, CLI command, MCP tool, hook, job) reaches: parts, tests, config. No name: list the entry points of the target

Usage: brickyard feature [OPTIONS] [NAME]...

Arguments:
  [NAME]...  An entry point name or path word; without it, every entry point is listed

Options:
      --target <TARGET>      A repo name, `repo:path/prefix` or a path prefix to look in
```

### `brickyard stats`

```text
Files and parts per language

Usage: brickyard stats [OPTIONS]
```

### `brickyard map`

```text
Levels of a repo: modules, units, and the imports, calls and tests edges, each exact or by-name. Target: a repo name, `repo:path/prefix` or a path prefix; none lists the repos of a workspace store

Usage: brickyard map [OPTIONS] [TARGET]

Arguments:
  [TARGET]  A folder, a file, a repo name or `repo:path`; without it everything indexed

Options:
      --json                 Print JSON instead of text
      --all                  Print every module, unit and edge, however long; without it a long map shows folders and counts
      --large                With --all or --json: print it even when it is larger than 50 MB
```

### `brickyard eval`

```text
Recall of find on a labelled set; exits 1 below the baseline

Usage: brickyard eval [OPTIONS] <LABELS>

Arguments:
  <LABELS>  TOML file of `[[case]]` entries, each with `query` (words to search) and `expect` (the part it should find)

Options:
      --baseline <BASELINE>  JSON file of an earlier run, written by `--write-baseline`, to compare with
      --write-baseline       Write this run as the new baseline
```

### `brickyard change`

```text
Send a JSON change request (edit, add or replace) and print the immediate result. Reads the request from FILE, or from stdin when omitted or `-`; exit 1 when refused

Usage: brickyard change [OPTIONS] [FILE]

Arguments:
  [FILE]  File with the JSON request; `-` or nothing reads stdin

Options:
      --dry-run              Validate and report without writing (overrides the request's dry_run)
```

### `brickyard audit`

```text
Run the built-in code checks (the codex, see `rules`). Exits 1 while open findings remain

Usage: brickyard audit [OPTIONS] [TARGET]

Arguments:
  [TARGET]  A folder, a repo name or `repo:path`; without it everything indexed

Options:
      --severity <SEVERITY>  Only findings of this severity: invariant, policy, preference or fact
      --page <PAGE>          Which page of a long answer to print [default: 1]
      --json                 Print every finding as JSON instead of one page of text
```

### `brickyard context`

```text
A path or part name: rules, matching parts and open findings. A task in plain words: the closest existing parts. With `--task` or `--name` it only reads the index, fast enough to ask before a write

Usage: brickyard context [OPTIONS] [TARGET]...

Arguments:
  [TARGET]...  A path, or the words of the task

Options:
      --json                 Print JSON instead of text
      --task <TASK>          What is about to be written, in plain words
      --name <NAME>          The name of a function about to be written; repeatable
      --repo <REPO>          The repo you work in: its parts rank higher
      --path <PATH>          The file being written, absolute or relative to `--repo`
      --lang <LANG>          Only parts of this language; taken from `--path` when not given
      --code-stdin           The new text is on stdin, for the practices that look at it
```

### `brickyard bug`

```text
Add, list, show or close a bug record linked to paths, findings and proofs

Usage: brickyard bug [OPTIONS] <COMMAND>

Commands:
  add    Record a bug from a symptom, repro or stack trace
  list   List open bugs by default; `--status closed` or `all` otherwise
  show   Show one bug and its links
  close  Close a bug, optionally recording a passing proof key or note
  help   Print this message or the help of the given subcommand(s)
```

### `brickyard bug add`

```text
Record a bug from a symptom, repro or stack trace

Usage: brickyard bug add [OPTIONS] <TITLE>

Arguments:
  <TITLE>  One line that names the bug

Options:
      --symptom <SYMPTOM>    What goes wrong
      --repro <REPRO>        How to make it happen
      --stack <STACK>        Stack trace file; parsed frames become links and correlation seeds
      --repo <REPO>          Repo name (workspace store)
      --path <PATH>          Repo-relative path, or `repo:path`
      --finding <FINDINGS>   Existing finding ID to link as evidence (repeatable)
```

### `brickyard bug list`

```text
List open bugs by default; `--status closed` or `all` otherwise

Usage: brickyard bug list [OPTIONS]

Options:
      --status <STATUS>      open (default), closed or all
```

### `brickyard bug show`

```text
Show one bug and its links

Usage: brickyard bug show [OPTIONS] <ID>

Arguments:
  <ID>  Bug ID, as `bug add` printed it
```

### `brickyard bug close`

```text
Close a bug, optionally recording a passing proof key or note

Usage: brickyard bug close [OPTIONS] <ID>

Arguments:
  <ID>  Bug ID, as `bug add` printed it

Options:
      --proof <PROOF>        Key of a passing `proof` run, or a note on how the fix was checked
      --part <PARTS>         Changed part(s) to link as fix evidence: `path:line` or `repo:path:line` (repeatable)
```

### `brickyard correlate`

```text
Correlate a bug, finding, stack trace or path with parts, callers, tests, findings, duplicates, ledger and proofs

Usage: brickyard correlate [OPTIONS] [TARGET]

Arguments:
  [TARGET]  A bug ID, a finding ID, a path or a piece of a stack trace

Options:
      --repo <REPO>          Repo name when paths/stack frames need disambiguating in a workspace store
      --stack <STACK>        Read a stack trace from this file instead of embedding it in target
```

### `brickyard findings`

```text
Import findings from another checker (JSON) or list them

Usage: brickyard findings [OPTIONS] <COMMAND>

Commands:
  import  Import findings (a checker's JSON report or a plain list of findings) from FILE or stdin (`-`)
  list    List imported external findings
  help    Print this message or the help of the given subcommand(s)
```

### `brickyard findings import`

```text
Import findings (a checker's JSON report or a plain list of findings) from FILE or stdin (`-`)

Usage: brickyard findings import [OPTIONS] <SOURCE> <FILE>

Arguments:
  <SOURCE>  Name of the checker the findings come from
  <FILE>    The checker's JSON report, or `-` for stdin

Options:
      --repo <REPO>          Repo name (workspace store)
```

### `brickyard findings list`

```text
List imported external findings

Usage: brickyard findings list [OPTIONS]

Options:
      --source <SOURCE>      Only findings of this checker
      --repo <REPO>          Only this repo
      --path <PATH>          Only this file or folder
```

### `brickyard group`

```text
Root-cause groups: create, add members, label candidate/confirmed/rejected, show or list

Usage: brickyard group [OPTIONS] <COMMAND>

Commands:
  create  Create a root-cause group from bug/finding members
  add     Add bugs and/or findings to an existing group
  label   Label a group candidate, confirmed or rejected, optionally with a proof key
  show    Show one group and its members
  list    List groups, all statuses by default
  help    Print this message or the help of the given subcommand(s)
```

### `brickyard group create`

```text
Create a root-cause group from bug/finding members

Usage: brickyard group create [OPTIONS] <TITLE>

Arguments:
  <TITLE>  The shared root cause in one line

Options:
      --bug <BUGS>           Bug ID to put in the group (repeatable)
      --finding <FINDINGS>   Finding ID to put in the group (repeatable)
```

### `brickyard group add`

```text
Add bugs and/or findings to an existing group

Usage: brickyard group add [OPTIONS] <ID>

Arguments:
  <ID>  Group ID, as `group create` printed it

Options:
      --bug <BUGS>           Bug ID to add (repeatable)
      --finding <FINDINGS>   Finding ID to add (repeatable)
```

### `brickyard group label`

```text
Label a group candidate, confirmed or rejected, optionally with a proof key

Usage: brickyard group label [OPTIONS] --status <STATUS> <ID>

Arguments:
  <ID>  Group ID, as `group create` printed it

Options:
      --status <STATUS>      candidate, confirmed or rejected
      --proof <PROOF>        Key of a `proof` run that backs the label
```

### `brickyard group show`

```text
Show one group and its members

Usage: brickyard group show [OPTIONS] <ID>

Arguments:
  <ID>  Group ID, as `group create` printed it
```

### `brickyard group list`

```text
List groups, all statuses by default

Usage: brickyard group list [OPTIONS]

Options:
      --status <STATUS>      Only this status: candidate, confirmed or rejected
```

### `brickyard tests`

```text
Import per-test failures (JUnit XML or JSON) as structured facts

Usage: brickyard tests [OPTIONS] <COMMAND>

Commands:
  import  Import per-test failures from JUnit XML or JSON, or `results` rows (FILE or `-` for stdin)
  result  Did a test file already pass, what did it read and cost, why would it run again
  help    Print this message or the help of the given subcommand(s)
```

### `brickyard tests import`

```text
Import per-test failures from JUnit XML or JSON, or `results` rows (FILE or `-` for stdin)

Usage: brickyard tests import [OPTIONS] <FILE>

Arguments:
  <FILE>  Report file, or `-` for stdin

Options:
      --repo <REPO>          Repo the results belong to, when several are indexed
```

### `brickyard tests result`

```text
Did a test file already pass, what did it read and cost, why would it run again

Usage: brickyard tests result [OPTIONS] <TEST>

Arguments:
  <TEST>  Test file, by path or name

Options:
      --repo <REPO>          Repo the results belong to, when several are indexed
      --reads                Also list what its last pass read
```

### `brickyard coverage`

```text
Import line coverage (LCOV or JSON) as structured facts

Usage: brickyard coverage [OPTIONS] <COMMAND>

Commands:
  import  Import line coverage from LCOV or JSON (FILE or `-` for stdin)
  help    Print this message or the help of the given subcommand(s)
```

### `brickyard coverage import`

```text
Import line coverage from LCOV or JSON (FILE or `-` for stdin)

Usage: brickyard coverage import [OPTIONS] <FILE>

Arguments:
  <FILE>  Report file, or `-` for stdin

Options:
      --repo <REPO>          Repo the coverage belongs to, when several are indexed
```

### `brickyard history`

```text
Refresh git churn and co-change facts from local history

Usage: brickyard history [OPTIONS] <COMMAND>

Commands:
  refresh  Refresh git churn and co-change facts from local history
  help     Print this message or the help of the given subcommand(s)
```

### `brickyard history refresh`

```text
Refresh git churn and co-change facts from local history

Usage: brickyard history refresh [OPTIONS]

Options:
      --repo <REPO>          Only this repo, when several are indexed
      --limit <LIMIT>        Only inspect the most recent N commits
```

### `brickyard rules`

```text
List the built-in code checks (the codex): severity, what each looks for and the next step

Usage: brickyard rules [OPTIONS]
```

### `brickyard waive`

```text
Record a waiver for one finding ID with a reason

Usage: brickyard waive [OPTIONS] --reason <REASON> <FINDING>

Arguments:
  <FINDING>  Finding ID, as `audit` prints it

Options:
      --reason <REASON>      Why the finding stays
      --until <UNTIL>        Optional expiry date (YYYY-MM-DD) or epoch seconds/ms
```

### `brickyard claim`

```text
Reserve a piece of work so parallel agents do not do it twice; the claim expires

Usage: brickyard claim [OPTIONS] --agent <AGENT> --reason <REASON> <SCOPE>

Arguments:
  <SCOPE>  What is claimed: a capability in your words, a finding ID or a part

Options:
      --agent <AGENT>        Name of the agent or person claiming
      --reason <REASON>      What the claim is for
      --ttl <TTL>            Lease seconds (default 3600)
```

### `brickyard release`

```text
Release one of your claims (see `claim`)

Usage: brickyard release [OPTIONS] --agent <AGENT> <SCOPE>

Arguments:
  <SCOPE>  The claimed scope, as `claims` lists it

Options:
      --agent <AGENT>        Name the claim was made under
```

### `brickyard claims`

```text
List active claims and their expiry times

Usage: brickyard claims [OPTIONS]
```

### `brickyard ledger`

```text
List the shared log of changes, refusals, waivers, claims and campaign steps

Usage: brickyard ledger [OPTIONS]

Options:
      --limit <LIMIT>        Only the latest N entries
```

### `brickyard notify`

```text
File each new invariant or policy finding with your own command ($BRICKYARD_BOARD_CMD), once per finding

Usage: brickyard notify [OPTIONS] [TARGET]

Arguments:
  [TARGET]  A folder, a repo name or `repo:path`; without it everything indexed

Options:
      --dry-run              List what would be filed; runs no command
```

### `brickyard proof`

```text
Run a repository proof command (tests/checks), cached by content hash + command; exits 1 on failure

Usage: brickyard proof [OPTIONS] --command <COMMAND>

Options:
      --repo <REPO>          Repo name; omit in a single-root store
      --command <COMMAND>    Shell command run in the repo root
      --no-cache             Ignore a cached result and run again
      --json                 Print JSON instead of text
```

### `brickyard campaign`

```text
Rewrite campaigns: one rename or clean-up across many repos, rolled back per repo when its test command fails

Usage: brickyard campaign [OPTIONS] <COMMAND>

Commands:
  plan    Plan a mechanical campaign: --rename OLD=NEW or --rule reuse.duplicate-shape, optional scope target and proof command
  apply   Apply a campaign tree by tree; refusals roll back that tree only
  status  Show one campaign in full, or list all campaigns
  pause   Pause a campaign so apply refuses until resumed
  resume  Resume a paused campaign
  help    Print this message or the help of the given subcommand(s)
```

### `brickyard campaign plan`

```text
Plan a mechanical campaign: --rename OLD=NEW or --rule reuse.duplicate-shape, optional scope target and proof command

Usage: brickyard campaign plan [OPTIONS] <NAME> [TARGET]

Arguments:
  <NAME>    A name for the campaign, used by `apply` and `status`
  [TARGET]  Repo name or path prefix; omit for all trees

Options:
      --rename <RENAME>      OLD=NEW: rename a part everywhere it is used
      --rule <RULE>          Plan from a codex rule instead; `reuse.duplicate-shape` is supported
      --proof <PROOF>        Shell command that must pass after each repo is changed
```

### `brickyard campaign apply`

```text
Apply a campaign tree by tree; refusals roll back that tree only

Usage: brickyard campaign apply [OPTIONS] <NAME>

Arguments:
  <NAME>  Campaign name, as given to `plan`

Options:
      --allow-unproven       Apply behavior-changing items without tests/proof, labelled unproven
      --dry-run              Report planned outcomes without writing or changing status
```

### `brickyard campaign status`

```text
Show one campaign in full, or list all campaigns

Usage: brickyard campaign status [OPTIONS] [NAME]

Arguments:
  [NAME]  Campaign name; without it all campaigns are listed
```

### `brickyard campaign pause`

```text
Pause a campaign so apply refuses until resumed

Usage: brickyard campaign pause [OPTIONS] <NAME>

Arguments:
  <NAME>  Campaign name, as given to `plan`
```

### `brickyard campaign resume`

```text
Resume a paused campaign

Usage: brickyard campaign resume [OPTIONS] <NAME>

Arguments:
  <NAME>  Campaign name, as given to `plan`
```

### `brickyard design`

```text
Design domain: tokens, components, patterns and rules from DESIGN.md, CSS and code

Usage: brickyard design [OPTIONS] <COMMAND>

Commands:
  stats      Design parts, files and notes in the store
  find       Find design parts by name, value or text
  show       Print one design part by name
  map        Design parts by level: tokens, components, patterns and rules
  dups       Same-shape design parts (same token name or component shape); CSS classes only with --kind class
  same       Same-shape design parts matching a query
  guard      Refuse a new design part whose shape copies an existing one; a miss receipt lets it pass
  take       Take a design part into a product: places code/tokens with closure, or prints a porting brief
  rationale  Explicit values, decision rationale and external verification from DESIGN.md
  verdict    Show UI review records (verdicts and screenshots) of design parts, and whether each screenshot is out of date
  help       Print this message or the help of the given subcommand(s)
```

### `brickyard design stats`

```text
Design parts, files and notes in the store

Usage: brickyard design stats [OPTIONS]

Options:
      --json                 Print JSON instead of text
```

### `brickyard design find`

```text
Find design parts by name, value or text

Usage: brickyard design find [OPTIONS] [WORDS]...

Arguments:
  [WORDS]...  Design words or identifiers

Options:
      --kind <KIND>          Only this kind: token, component, class, pattern or rule
      --repo <REPO>          Only this repo
      --limit <LIMIT>        Exact result count
      --json                 Print JSON instead of text
```

### `brickyard design show`

```text
Print one design part by name

Usage: brickyard design show [OPTIONS] <AT>

Arguments:
  <AT>  Design part name

Options:
      --json                 Print JSON instead of text
```

### `brickyard design map`

```text
Design parts by level: tokens, components, patterns and rules

Usage: brickyard design map [OPTIONS] [TARGET]

Arguments:
  [TARGET]  A repo name or path; without it everything indexed

Options:
      --json                 Print JSON instead of text
```

### `brickyard design dups`

```text
Same-shape design parts (same token name or component shape); CSS classes only with --kind class

Usage: brickyard design dups [OPTIONS]

Options:
      --kind <KIND>          Only this kind: token, component, class, pattern or rule
      --json                 Print JSON instead of text
```

### `brickyard design same`

```text
Same-shape design parts matching a query

Usage: brickyard design same [OPTIONS] [WORDS]...

Arguments:
  [WORDS]...  Words naming the part, for example `button`

Options:
      --kind <KIND>          Only this kind: token, component, class, pattern or rule
```

### `brickyard design guard`

```text
Refuse a new design part whose shape copies an existing one; a miss receipt lets it pass

Usage: brickyard design guard [OPTIONS]

Options:
      --file <FILES>         Files to check (repeatable). Without this, checks staged files from git
      --staged               Check staged files (default when no --file is given)
      --receipt <RECEIPT>    Record a miss receipt for these candidates: why they are different, not copies
```

### `brickyard design take`

```text
Take a design part into a product: places code/tokens with closure, or prints a porting brief

Usage: brickyard design take [OPTIONS] --into <INTO> <PART>

Arguments:
  <PART>  Part name (token, component, pattern) or pattern to port

Options:
      --into <INTO>          Target product root name or directory
      --brief                Print a porting brief instead of writing files
```

### `brickyard design rationale`

```text
Explicit values, decision rationale and external verification from DESIGN.md

Usage: brickyard design rationale [OPTIONS] [WORDS]...

Arguments:
  [WORDS]...  Words to search for; none lists everything

Options:
      --kind <KIND>          Filter by kind: value, decision or evidence
```

### `brickyard design verdict`

```text
Show UI review records (verdicts and screenshots) of design parts, and whether each screenshot is out of date

Usage: brickyard design verdict [OPTIONS] [TARGET]

Arguments:
  [TARGET]  Product/repo to inspect; omit for all

Options:
      --all                  List every evidence line, not just the latest few
      --json                 Print JSON instead of text
```

### `brickyard references`

```text
Public repos you did not write, to read how others solved a problem; kept apart ($BRICKYARD_REFERENCES)

Usage: brickyard references [OPTIONS] <COMMAND>

Commands:
  add     Add https git URLs (cloned shallow) or local folders (indexed where they are, never changed)
  list    Name, source, commit, licence, parts, source bytes, topics and origin of each repo
  remove  Drop a repo's parts, and its clone when `add` made one
  update  Fetch the clones and reindex changed files; all repos without a name
  eval    Count the first-five hits of a labelled question set (eval/references.toml) against the store
  find    Find parts by what they do, in reference repos only
  take    Copy a part and all it needs into a project. Its code is placed and read, never run
  show    Show a hit with its commit and licence, by repo:path:line or name
  help    Print this message or the help of the given subcommand(s)
```

### `brickyard references add`

```text
Add https git URLs (cloned shallow) or local folders (indexed where they are, never changed)

Usage: brickyard references add [OPTIONS] <SOURCES>...

Arguments:
  <SOURCES>...  https git URLs or local folders

Options:
      --topic <TOPICS>       What the repo is for; repeat for several. Adding a repo again merges them
      --from <FROM>          Where you learned about the repo: free text or a URL
```

### `brickyard references list`

```text
Name, source, commit, licence, parts, source bytes, topics and origin of each repo

Usage: brickyard references list [OPTIONS]

Options:
      --topic <TOPICS>       Only repos with this topic; repeat for several
```

### `brickyard references remove`

```text
Drop a repo's parts, and its clone when `add` made one

Usage: brickyard references remove [OPTIONS] <NAME>

Arguments:
  <NAME>  Repo name, as `references list` prints it
```

### `brickyard references update`

```text
Fetch the clones and reindex changed files; all repos without a name

Usage: brickyard references update [OPTIONS] [NAME]

Arguments:
  [NAME]  Only this repo
```

### `brickyard references eval`

```text
Count the first-five hits of a labelled question set (eval/references.toml) against the store

Usage: brickyard references eval [OPTIONS] <LABELS>

Arguments:
  <LABELS>  The question set, a TOML file
```

### `brickyard references find`

```text
Find parts by what they do, in reference repos only

Usage: brickyard references find [OPTIONS] [WORDS]...

Arguments:
  [WORDS]...  What the code does, in words

Options:
      --kind <KIND>          Only parts of this kind: fn, method, class, struct and the like
      --lang <LANG>          Only this language: rust, python, go and so on
      --repo <REPO>          Only this repo
      --topic <TOPICS>       Only repos with this topic; repeat for several
      --limit <LIMIT>        Exact result count; default cuts at the largest score drop
      --json                 Print JSON instead of text
```

### `brickyard references take`

```text
Copy a part and all it needs into a project. Its code is placed and read, never run

Usage: brickyard references take [OPTIONS] --into <INTO> <PARTS>...

Arguments:
  <PARTS>...  Parts to take: a name, `repo:name` or `repo:path:line`

Options:
      --into <INTO>
          The project folder to take into; it may be empty or not exist yet
      --dry-run
          Print what would be taken and write nothing
      --allow-copyleft
          Take copyleft code, whose terms the target then takes on
      --allow-unresolved
          Write although some names cannot be resolved; they are listed
      --without <WITHOUT>
          Stop at this name instead of following it; repeat for several
      --no-tests
          Leave the tests behind
      --copy
          Copy your own code although the target could depend on it
      --depend
          Add the dependency instead of a copy
      --example-input <EXAMPLE_INPUT>
          An input, with the output wanted for it; kept in the report, not run yet
      --example-output <EXAMPLE_OUTPUT>
          The output wanted for `--example-input`
      --json
          Print JSON instead of text
```

### `brickyard references show`

```text
Show a hit with its commit and licence, by repo:path:line or name

Usage: brickyard references show [OPTIONS] <AT>

Arguments:
  <AT>  A `repo:path:line` or name from `references find`

Options:
      --json                 Print JSON instead of text
```

### `brickyard check`

```text
What a diff brought in, on its changed lines: a copy of an existing function, a copy left behind, a weak test. Warns only. Reads the index as it is and keeps one row per finding. Exit 0: checked. 3: not checked

Usage: brickyard check [OPTIONS] --base <BASE> --at <AT>

Options:
      --dir <DIR>            The repo's main checkout, a linked worktree of it, or a folder inside one [default: .]
      --base <BASE>          The commit the change is compared with, from where the two part
      --head <HEAD>          The commit to read. Without it: the files as they are, uncommitted and new ones included
      --at <AT>              `ship` before the change is sent, `merge` after it landed: a finding still there then counts as ignored [possible values: ship, merge]
      --branch <BRANCH>      The change's branch, whose findings this run may close. At ship: the one checked out
      --no-record            Keep no row
      --json                 Print the findings as JSON
```

### `brickyard twins`

```text
For each function a change added to one file, the existing one that seems to do the same job. Reads the store as it is: no refresh, no write

Usage: brickyard twins [OPTIONS] <FILE>

Arguments:
  <FILE>  The changed file, as it is now

Options:
      --old <OLD>            Its text before the change (`-` reads stdin); left out, every function of the file is new
      --all                  Every candidate with its score, not only the best one above the line
      --json                 Print JSON instead of text
```

### `brickyard take`

```text
Copy a part and all it needs (helpers, packages, tests, licence) into a project

Usage: brickyard take [OPTIONS] --into <INTO> <PARTS>...

Arguments:
  <PARTS>...  Parts to take: a name, `repo:name` or `repo:path:line`

Options:
      --into <INTO>
          The project folder to take into; it may be empty or not exist yet
      --dry-run
          Print what would be taken and write nothing
      --allow-copyleft
          Take copyleft code, whose terms the target then takes on
      --allow-unresolved
          Write although some names cannot be resolved; they are listed
      --without <WITHOUT>
          Stop at this name instead of following it; repeat for several
      --no-tests
          Leave the tests behind
      --copy
          Copy your own code although the target could depend on it
      --depend
          Add the dependency instead of a copy
      --example-input <EXAMPLE_INPUT>
          An input, with the output wanted for it; kept in the report, not run yet
      --example-output <EXAMPLE_OUTPUT>
          The output wanted for `--example-input`
      --json
          Print JSON instead of text
```

### `brickyard mcp`

```text
MCP server on stdio

Usage: brickyard mcp [OPTIONS]

Options:
      --tools <TOOLS>        Which tools to offer: all, or groups joined by commas: core, read, write, checks, references, coordination, campaigns, triage, design [default: all]
```

### `brickyard doctor`

```text
Print a redacted, paste-able report for bug reports; exits 1 when a check fails. Sends nothing anywhere

Usage: brickyard doctor [OPTIONS]
```

### `brickyard languages`

```text
Languages added by configuration: what each covers, whether it works, and getting its grammar

Usage: brickyard languages [OPTIONS] <COMMAND>

Commands:
  list   Each added language, the files it covers and whether its grammar is here
  check  Try every fetched grammar on its entry's sample; exits 1 when one fails
  fetch  Download the pinned grammars that are not here yet: the named languages, or all of them
  help   Print this message or the help of the given subcommand(s)
```

### `brickyard languages list`

```text
Each added language, the files it covers and whether its grammar is here

Usage: brickyard languages list [OPTIONS]
```

### `brickyard languages check`

```text
Try every fetched grammar on its entry's sample; exits 1 when one fails

Usage: brickyard languages check [OPTIONS]
```

### `brickyard languages fetch`

```text
Download the pinned grammars that are not here yet: the named languages, or all of them

Usage: brickyard languages fetch [OPTIONS] [NAMES]...

Arguments:
  [NAMES]...  Language names, as `languages list` prints them
```

### `brickyard taste`

```text
Search a taste ledger: written likes, dislikes and rules for UI work (`--ledger` or $BRICKYARD_TASTE_LEDGER)

Usage: brickyard taste [OPTIONS] <COMMAND>

Commands:
  find    Search taste verdicts and rules by words; omit words to list entries
  show    Print one entry by id
  render  Render the structured ledger as markdown for humans
  help    Print this message or the help of the given subcommand(s)
```

### `brickyard taste find`

```text
Search taste verdicts and rules by words; omit words to list entries

Usage: brickyard taste find [OPTIONS] [WORDS]...

Arguments:
  [WORDS]...  Words to search for; none lists every entry

Options:
      --kind <KIND>              Only this kind: like, dislike or rule [possible values: like, dislike, rule]
      --precedence <PRECEDENCE>  Only this precedence: owner-verdict or standing-rule [possible values: owner-verdict, standing-rule]
      --scope <SCOPE>            Only this scope: global or project [possible values: global, project]
      --project <PROJECT>        Only this project
      --limit <LIMIT>            Exact result count; default keeps all matches
      --json                     Print JSON instead of one line per entry
```

### `brickyard taste show`

```text
Print one entry by id

Usage: brickyard taste show [OPTIONS] <ID>

Arguments:
  <ID>  Entry ID, as `taste find` prints it

Options:
      --json                 Print JSON instead of the field view
```

### `brickyard taste render`

```text
Render the structured ledger as markdown for humans

Usage: brickyard taste render [OPTIONS]
```

<!-- /commands -->
