# Changelog


## Unreleased (2026-12-20)

### Changed
- **take:** `brickyard take PART --into DIR` and the MCP tool `take` copy a part into another project with what it uses, its packages, tests and licence, and record where it came from (Rust, Python, TypeScript and JavaScript)
- **references find:** a repo's own code ranks above vendored copies, which are named as copies; a part names the words it lacks, and the answer is no longer cut to one hit
- **references eval:** `brickyard references eval <labels.toml>` counts the first five hits of a labelled question set against the store
- **files that are not UTF-8:** a Latin-1 name is read whole (`café`, not `caf`) by `find`, `show`, `callers`, `text` and `design`, with its signature; the constants in a file outline read the same way
- **indexes from an earlier build:** the next refresh reads every file again, once, when what is read out of a file has changed; no file needs touching, no database needs deleting, and bugs, waivers, claims, groups and the ledger stay
- **Linux builds on older systems:** release builds are made on Ubuntu 22.04, so Debian 12 no longer prints a `GLIBC_2.39` warning on every command
- **find says when nothing matches:** when no part has more than a third of what was asked, rare words counting more, the answer starts with a line that says so; the closest parts still follow
- **map on a large repo:** an answer longer than one page shows folders with their file and part counts and the command for the rest; `--all` and `--json` keep everything, and MCP `page` returns one page of it
- **a very large map asks first:** `map --all` or `--json` that would pass 50 MB prints nothing, names the expected size and asks for `--large`; on a repo of 21,800 files it is 7.8 GB
- **memory on a large repo:** `map`, `audit`, `campaign`, `triage` and the change tools no longer hold every edge between parts at once; on a repo of 22,000 files `map` took more than 26 GB and did not finish
- **withheld names:** a copy of a secret file is withheld with its mark at the end or before the extension (`secrets copy.yaml`, `id_rsa (1)`, `.id_rsa.swp`), so is what `show` and `callers` read through a link that passes a secret name, and `show --json` prints neither source nor signature for such a path
- **tool groups:** `brickyard mcp --tools core|all|<groups>` offers only those tools, and the server instructions name only them; the default stays `all`
- **first-run answers:** with neither `HOME` nor `XDG_STATE_HOME` set, brickyard now says so instead of writing its index into the current folder; `index` names folders it could not read; a `--lang` or `--kind` that nothing has says what there is; a `find` answer stops at one page unless `--limit` asks for more
- **MCP server name and words:** the server calls itself `brickyard` with its version; "codex" reads "code checks"
- **taste ledger:** the repo no longer carries a ledger of its own; `examples/taste/` has a neutral one and its format
- **third-party notices:** `THIRD-PARTY-NOTICES.md` holds the licence texts of everything linked into a release build
- **version and docs:** `--version` adds the commit it was built from; the guide says that releases exist and for which platforms
- **README commands are checked:** every command in the README runs against the build (`cargo test`) and against the latest release (`readme-release` workflow)
- **accented style names:** `.créer` or `--côté` in a style sheet is one name to the `design` commands, also in a UTF-8 file
- **a release waits for CI:** the release workflow first checks that the commit is on `main` and that `ci` and both Debian jobs succeeded on it, and stops otherwise; if it was tagged while they ran, run the release again after
- **no default board command:** `notify` runs only the command in `BRICKYARD_BOARD_CMD`, and says so when it is unset; before, it ran `wh board add`
- **help text:** every command and argument has a description; server instructions no longer assume one setup
- **what is indexed:** `index`, `doctor` and the first answer say when a `repos.toml` above the current repo replaces it, and `index`, `find` and `dups` say "nothing indexed" on an index with no code

### Added
- **one answer per test:** `tests import` also takes a runner's `results` rows (status, why it runs again, last pass, what it read, CPU seconds); `tests result FILE` and MCP `test_result` answer whether a test already passed (MCP: 56 tools); rows of a repo the store does not hold are refused
- **check a change:** `brickyard check --dir DIR --base REV [--head REV]` reports copies of existing functions, same-shape copies left untouched and weak tests on the added lines of a diff; `--json` for hooks, warn only, one row per finding in the facts store (shown, fixed, waived, ignored); `brickyard waive` accepts its ids
- **facts store:** test results, coverage, waivers, bugs, campaigns and the ledger live in a database of their own with its own forward-only schema, so a new index format or repo list keeps them; `doctor` prints its path, version and row counts
- **every repo of ours:** a `repos.toml` store indexes every personal or infra repo that is not archived, not only the active ones, and never anything under `work/`
- **paged answers:** `dups` and `audit` print totals and one page of at most 8,000 characters; `--page N` (MCP `page`) prints the next; `--json` holds everything
- **languages by configuration:** `brickyard languages list|check|fetch`; an entry (extensions, pinned WebAssembly grammar, query, sample) adds a language without a new release; 14 entries ship; building now needs Rust 1.95
- **twins:** `brickyard twins FILE [--old BEFORE]` names the existing function a newly added one copies or seems to repeat; read-only, `--json` for hooks
- **take:** `brickyard take PART --into DIR` (MCP tool `take`) copies a part with its helpers, packages, tests and licence into another project of the same language and records its origin; `--dry-run` lists everything, code without a licence and names that cannot be resolved are refused, the lines added to the manifest are listed
- **references reads:** `references find`, `show` and `list` only read the store; after a schema change or on an empty index they name `brickyard references update`, which refills it, in place of refilling it themselves
- **references for agents:** MCP tools `references_find`, `references_show` and `references_list`, read-only; `--topic` on `find` and `list`; the best hit of each repository comes first; hits carry topics and a link to the file
- **references:** `brickyard references add|list|remove|update|find|show` searches selected public repositories in a store and clone folder of their own (`BRICKYARD_REFERENCES`), with repo, commit and licence on every hit; github.com repos come as source archives, the code is never built or run


### Schema

- Database schema: 12 → 14

### Features
- **find:** ranks by the words inside a part too, matches other forms of a word, puts the caller's repo first and test code lower
- **lookups:** `show <path>` outlines a file and `show` takes several targets; `map` on one file prints the outline and imports instead of every edge
- **lookups:** `text` searches literals in indexed files and reports the part and line; `callers` lists who calls or uses a name and which tests import its module
- **callers:** reads every repo, language and script that mentions the name, says what it searched and what it did not, and marks a definition whose file changed after indexing
- **lookups:** `find`, `show` and `callers` answer from the index, check the files they name and refresh the rest in the background; the answer says how old the index is
- **lookups:** secret files (`.env`, key files, `credentials.json`) are named by path and line, never printed; source files are printed whatever their name
- **lookups:** `text` searches every git-tracked text file; `show` takes names, files and line ranges together, picks one of several same-named parts by the files named beside it and says why, or says that nothing tells them apart; both read a commit with `--ref`
- **lookups:** long `text` and `callers` answers give totals first, then the nearest lines and the command for the rest
- **lookups:** `callers`, `text` and a missed `show` name the files and folders that could not be read, and `callers` does not count their repo as searched
- **lookups:** `show`, `map`, `text` and `callers` run inside a linked worktree answer from its files and say which root answered
- **show:** the file's open codex findings are counted in one line; `--findings` (MCP `findings`) lists them
- **triage:** bug records (`bug add/list/show/close`), external checker findings import (`findings import/list`) and deterministic `correlate` over stack frames, paths, graph edges, duplicate shapes, findings, ledger and failed proofs
- **root-cause groups:** `group create/add/label/show/list`, candidate/confirmed/rejected labels with proof-key validation, grouping suggestions from shared evidence and `root-cause groups` in `bug show`/`correlate`
- **fix and regression evidence:** `bug close --part` plus frame-derived part links, clone/worktree path propagation in `correlate`, and regression gaps when no test edge reaches a matched part
- **test and history inputs:** `tests import` (JUnit XML/JSON), `coverage import` (LCOV/JSON) and `history refresh` (local git churn/co-change), all correlated with failing tests, coverage gaps and history facts
- MCP: `bug_add`, `bug_list`, `bug_show`, `bug_close`, `correlate`, `findings_import`, `findings_list`, `group_create`, `group_add`, `group_label`, `group_show`, `group_list`, `tests_import`, `coverage_import`, `history_refresh` (50 tools total)


## v1.0.0 (2026-12-20)


### Schema

- Database schema: 3 → 12

### Features
- **design:** Design domain, MCP design verbs, guard/take and ui-gate evidence (#21)
- Codex, change plane, campaigns and strict MCP schemas (breaking)
- Add design rationale parsing, refresh and CLI (#22)

### Performance
- **store:** Index worktree roots lazily


