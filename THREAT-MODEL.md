# Threat model: brickyard

Last reviewed: 2027-01-01 (gate run on `feat/s0-b3`)

## 1. What are we working on

Brickyard is a local Rust CLI and stdio MCP server. It indexes code and design parts from the owner's
personal and infra repositories into a SQLite store, answers queries with test/use/copy/change facts,
finds same implementations, entry points and feature reach across repos, applies checked change requests,
runs requested proof commands, records coordination state (claims, waivers, ledger), plans/applies
proof-backed campaigns across repository trees, files board items, stores bug/root-cause triage records,
imports checker findings/test/coverage facts and caches local git churn/co-change for deterministic
correlation.

```
agent / MCP client --stdio JSON-RPC--> brickyard (src/main.rs, src/mcp.rs)
                                          |-- store + indexed repo files (~/.local/state/brickyard/*.db)
                                          |-- shell proof command in a repo root (src/proof.rs)
                                          |-- local report/stack inputs and `git log` in a repo root (src/triage.rs)
                                          |-- `git rev-parse`/`diff`/`log` in an indexed repo root (src/partfacts.rs, `same`)
                                          |-- indexed source spans read for config literals (src/feature.rs)
                                          '-- board command BRICKYARD_BOARD_CMD (src/codex.rs notify)
```

There is no listening socket and no credential handling; the one HTTP client is the archive download below. `brickyard mcp` is a stdio process
started by a local client (Claude Code, OpenCode, Claude Desktop, devbox seat). Triage correlation is
deterministic: no model calls, no scores, and inputs are treated as facts/data rather than instructions.

`brickyard references` (src/references.rs) is the one path that takes code from strangers: it runs `git`
to clone or fetch an https URL, or downloads a github.com source archive (src/archive.rs, https, no
credential), then reads and parses the files into a second store.

**Assets:** integrity of the owner's personal and infra repos (`work/` and `oss/` must never enter the
workspace store or be written); the shared store, waivers, claims, ledger, bugs/root-cause groups and imported triage facts; host
availability and repository containment (path and symlink containment); secrets in environment/files (never
read into store, outputs, ledger or command arguments); board items (deduplicated, no duplicates).

**Actors:** the owner; local AI agents / MCP clients (trusted local callers whose tool arguments are
untrusted); repository content, filenames and imported finding/test/coverage/stack text (untrusted data);
owner-configured proof/board commands and `blueprint.toml`/`codex.toml` files (same trust as the repo's build
files).

**Dangerous functions:** filesystem writes (`src/change.rs`, `src/campaign.rs`, `src/design.rs`); shell
commands and local report reads (`src/proof.rs`, `src/codex.rs::notify`, `src/triage.rs::history_refresh`,
`src/partfacts.rs` git commands, `src/feature.rs` source-span reads, `src/main.rs` CLI stack/report inputs;
MCP `correlate` never reads local files); SQL via `rusqlite` (`src/store.rs`,
`src/codex.rs`, `src/coord.rs`, `src/campaign.rs`, `src/triage.rs`, `src/query.rs`, `src/same.rs`); filesystem walks and indexing
(`src/store.rs`, `src/parse.rs`).

## 2. What can go wrong

| Threat | STRIDE | Entry point | Reference |
|---|---|---|---|
| Path traversal or symlink escape writes outside the indexed root | T/E | `edit`, `add`, `replace`, `rename`, `delete`, `move`, `design_take`, campaign apply | ASVS 1.2.4; floor 26 |
| Arbitrary proof command executed by an MCP client | E | `proof`, `campaign_plan(proof)`, campaign apply | floor 13, 19; CS-MCP; dangerous function by design |
| Board command injection or duplicate filing | T | `notify` | floor 13, 19 |
| Employer `work/` or `oss/` repos indexed or read | I | manifest discovery, worktree roots | decision D-48 fence |
| Secrets or raw source copied into store/outputs/ledger | I | audit, show, ledger, proof cached output | floor 1, 20; S1 |
| `codex.toml` disables an invariant or weakens severity | T | `audit`, `rules` | codex spec: owner-controlled tighten-only |
| Invalid change request leaves an invalid tree or partial writes | T/E | change plane, campaign apply | ASVS 15.2; contract |
| SQL injection through rule/target/ids | T | CLI/MCP strings | ASVS 1.2.4 |
| Prompt-injected client drives destructive tools | E | MCP tools in clients that read untrusted text | floor 19, 20a; workspace tool classes |
| Duplicate work across parallel agents/worktrees | T | add, rename, campaign | C3/C4 spec |
| Untrusted triage facts (finding/test/coverage/stack/git text) reach an agent as instructions or overwrite stable records | T/I | `bug add/show`, `correlate`, `findings import/list`, `tests import`, `coverage import`, `history refresh`, `group *` | floor 19, 20a; S1/S6/S8 |
| Command or SQL injection through triage IDs, paths, repo names or imported fields | T/E | `bug *`, `group *`, `findings *`, `tests *`, `coverage *`, `history *`, `correlate` | ASVS 1.2.4; floor 13, 26 |
| Arbitrary local file or history read via a triage argument | I | CLI stack/report inputs (`--stack FILE`, `stack:FILE`, existing-file target), `history refresh` current_dir; MCP `correlate` rejects file paths/targets | local-caller boundary; S8 |
| Arbitrary local file or git history read through `find`, `same`, `feature` or `dups` | I | `src/partfacts.rs` runs `git rev-parse`/`diff`/`log` in the resolved indexed repo root when `same` prints change dates; `src/feature.rs` reads indexed source spans through `Store::abs`; indexing reads only indexed roots | local-caller boundary; fixed arguments; no shell |
| Untrusted source text, paths, names or config literals from the index reach an agent as instructions | T/I | `find` facts suffix, `same`, `feature`, `dups` output | floor 19, 20a; S8 |
| SQL injection through new `dups` filters, `same` query or `feature` target/name | T | CLI/MCP strings (`dups` target/repo/lang/group, `same` query/repo/lang, `feature` name/target) | ASVS 1.2.4; floor 13 |

## 3. What are we going to do about it

| Threat | Control | Where (file) | Test that proves it |
|---|---|---|---|
| Path escape | canonicalize existing path or parent; reject anything outside canonical root; worktree discovery rejects symlinks and requires canonical containment under the real worktree base; `design_take` only writes into indexed roots or contained paths; campaign snapshot/restore validates every path and only deletes files that were absent at snapshot; rename validates caller and import file paths; per-tree rollback restores on refusal and proof error | `src/change.rs` `ensure_inside`/`check_root`, `src/store.rs` `with_worktrees`, `src/design.rs` `resolve_target`, `src/campaign.rs` `snapshot_tree`/`restore_tree`, `src/proof.rs` `tree_hash` | `tests/change.rs`, `tests/slices.rs` (symlink escape, proof-error rollback, rename scope), `tests/design.rs` (`design_take` rejection) |
| Proof command | stdio-only server, no socket or HTTP; local caller trust boundary; runs in repo root; documented dangerous function; MCP annotation is destructive, non-idempotent and open-world; classification makes it a write tool denied in the deep preset; cache key hashes every repo file including non-indexed config/fixtures and gitignored inputs (excluding only `.git`, nested worktree roots and skip fences), and persists only status, exit code, timing and no output | `src/proof.rs`, `src/mcp.rs`, workspace `mcp-tool-classes.toml` | `tests/slices.rs` proof cache/non-indexed and gitignored invalidation/cached failure exit, `tests/mcp.rs` annotations |
| Board notify | values passed through `.env` variables, never interpolated into the shell string; default command is fixed `wh board add`; dedup via atomic `INSERT OR IGNORE` reservation in `notified_findings` before running the command, cleared on failure; destructive, non-idempotent open-world annotation | `src/codex.rs::notify`, `src/mcp.rs` | `tests/slices.rs` notify dedup and concurrent notify, `tests/mcp.rs` annotations |
| Employer repo fence | manifest takes only status active and kind personal or infra; main walk skips `.claude/worktrees`; only real (non-symlink) child directories canonically contained under the root's worktree base become roots named `repo@branch`; worktree roots stay lazy metadata until named, pointed into, resolved from an exclusive change path, or already carrying persisted code/manifest/design/take rows, so stale sessions do not bloat the workspace index | `src/store.rs` `with_worktrees`, `activate_mentions`, `indexed_repos`, `src/change.rs` `request_mentions` | `tests/slices.rs` worktree symlink escape, lazy roots/index-by-name-or-path/design-take/manifest/design-notes reopen, `at`-targeted change, wired check |
| Secrets | no credential read; outputs name paths/symbols, not env; syntax errors persist/print only node kind and line:col, never raw source text; proof cache persists no output; store is local under the user's state dir and fenced from work/oss repos | `src/parse.rs`, `src/store.rs`, `src/codex.rs`, `src/proof.rs`, `src/mcp.rs` | `tests/codex.rs` secret redaction, `tests/slices.rs` cached proof output, gate review |
| Codex weakening | `codex.toml` can only disable preference/fact rules and raise severity; invariants/policies always enforced | `src/codex.rs` `load_configs` | `tests/codex.rs` |
| Invalid/partial writes | syntax check and duplicate-shape guard before commit; rename updates only definition name, exact caller call-site callee spans and import specifiers that resolve to the renamed file, skipping calls shadowed by local/parameter bindings; campaign dry-run writes nothing; snapshot/restore validates containment and rolls back on refusal, proof failure or proof error | `src/change.rs`, `src/parse.rs`, `src/campaign.rs` | `tests/change.rs`, `tests/slices.rs` (dry-run, error rollback, scoped/shadowed rename, other-module imports) |
| SQL injection | prepared statements and bound parameters only | store modules | clippy/tests |
| Untrusted clients | strict `additionalProperties: false` schemas (breaking change in 1.0.0, documented in `UPGRADING.md`), truthful MCP annotations (proof/notify destructive and non-idempotent, claims read-only without deleting rows, ledger/timestamp-appending triage writes non-idempotent), deep preset denies every write tool; write/read classification in workspace config | `src/mcp.rs`, `src/coord.rs`, `UPGRADING.md`, workspace `mcp-tool-classes.toml` | `tests/mcp.rs` annotation/schema assertions and repeated-import ledger test, workspace `test_profiles.py` and `test_deep_preset.py` |
| Duplicate parallel work | cross-tree duplicate guard; claims are one conditional upsert with scope/agent/expiry predicate (expired takeover, same-agent refresh) and `claims` is read-only; shared ledger; SQLite busy timeout, WAL switch retried on busy during parallel fresh-store opens, immediate transactions for schema init and refresh, atomic board reservation | `src/coord.rs`, `src/codex.rs`, `src/store.rs`, `src/change.rs` | `tests/slices.rs` concurrent claim/expired takeover/concurrent notify |
| Triage facts and groups | deterministic correlation with no model, scores or shell interpolation; imported findings keep stable source-scoped IDs derived from source/rule/repo/path/line plus checker ID or ordinal and update mutable fields in place; group status is limited to candidate/confirmed/rejected and proof keys are checked against recorded proofs using the real 24-hex key shape (case-normalized, unknown proof-shaped keys and failed proofs refused); plain text stored/printed as evidence; grouping suggestions shell-quote every argument and only cite known findings; all matched evidence printed with no fixed caps/thresholds; strict MCP schemas and truthful annotations (ledger/timestamp-appending writes are non-idempotent); schema v14 tables dropped on reset | `src/triage.rs`, `src/proof.rs`, `src/store.rs`, `src/mcp.rs` | `tests/triage.rs` import stability/in-place update, lifecycle, proof refusal/casing, frame links, groups, clones, findings/path prefixes, shell-quote and uncapped evidence tests; `tests/mcp.rs` schema/annotation checks, file-input rejection and append-ledger behaviour |
| Triage process and SQL | `git log` runs with `Command::new("git")` fixed arguments and no shell in the resolved indexed repo root, optional limit parsed as `usize`; all triage SQL uses bound parameters and stable IDs; stack/report files are read only by the local CLI process (`git`/stack/report inputs), while MCP `correlate` accepts raw stack text and indexed paths only and never reads local files; no outbound network or secret reads | `src/triage.rs`, `src/main.rs`, `src/mcp.rs` | `tests/triage.rs` CLI/import/history tests, `tests/mcp.rs` MCP file-input rejection test, code review |
| Part facts, `same`, `feature`, scoped `dups` | `same` git facts run `Command::new("git")` with `-C` on the resolved indexed repo root and fixed arguments, no shell; one `git log --name-only` pass per repo cached by HEAD in the `changed`/`heads` tables; `feature` reads only indexed file spans resolved through `Store::abs` and emits only trimmed config-like literals (non-empty, no whitespace, known extension/filename), never raw source; all new SQL is bound parameters; entry tables `entries`, `entry_roots`, `entry_refs`, `heads`, `changed` are added through `ADDED_TABLES` without a schema version bump and `PARSER_VERSION` 2 reparses files once; output lines carry only paths, names, facts and config literals as data; `dups --group` accepts a shape-hash prefix only | `src/partfacts.rs`, `src/same.rs`, `src/feature.rs`, `src/entry.rs`, `src/query.rs`, `src/store.rs`, `src/mcp.rs` | `tests/consolidate.rs` workspace/facts/same/dups/feature and extensionless refresh tests, `tests/mcp.rs` schema/annotations, code review |

### Taking code into a project

`take` (CLI and MCP) writes into the folder the caller names, which need not be indexed: whoever may call the tool can
create source files there as the server's user. It writes only below that folder and refuses paths and links that leave
it. It replaces a whole file only when it wrote that file for the same piece and nobody edited it since. The target's
manifest and module list are edited, not owned: lines are added to what is there, the answer lists the lines that
differ, and a file that does not parse is left alone. Every file is written beside its place and then renamed, so a
failed or killed run can be run again. It builds and runs nothing from the source. Code taken from references is
untrusted and stays so after it is placed; its dependencies, added to the manifest, run when the target is built.
A file marked as holding secrets, a copy of one or a link to one is refused before it is read, in the source and in the
target. Not covered: another process changing the target while `take` runs. Guarded by `src/take/write.rs` (`within`, `write`),
`src/take/mod.rs` (`finish`) and `tests/take.rs`.

## 4. Did we do a good enough job

- Gate runs 2026-12-19 on branch `feat/change-requests` (engineering + security). Mechanical fast tier:
  `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` green on the current
  commit. Security gate review returned PASS with residual notes recorded in the PR body. Engineering
  review round 1 findings (rename scope/containment, atomic claim/notify, campaign rollback and dry-run,
  full-tree proof cache/exit code, annotations, symlink/design_take containment, syntax-error secret
  redaction, snapshot containment, strict-schema breaking change, regression tests) were fixed and
  re-tested. Engineering round 2 found that rename still rewrote shadowed calls and same-name imports
  from other modules, that the proof tree hash skipped gitignored inputs, that `campaign_plan` hints
  were not truthful, and that the gate record overclaimed; these are fixed with named regression tests
  (`rename_skips_shadowed_callables_and_other_module_imports`,
  `proof_cache_hashes_gitignored_inputs`) and recorded in the PR body. Round 3 found Python default
  arguments/decorators still missed by rename and a fresh-store `PRAGMA journal_mode=WAL` race that
  failed concurrent first-run opens with `database is locked`; fixed by Python body-only shadowing,
  decorator-inclusive part spans and retrying the WAL switch on busy, with
  `rename_scopes_python_defaults_decorators_and_shadowed_bodies` and repeated concurrent
  claim/notify runs.
- Lazy-worktree follow-up (`fix/lazy-worktrees`): workspace refresh with 1.0.0 walked ~1.1M
  files in 322 worktree directories and grew the workspace store to ~2.7 GB. `Root.lazy` and
  `Store::activate_mentions` keep worktrees as discovered metadata until named, pointed into,
  resolved from a change path or already carrying persisted `files`/`manifests`/`design_files`/
  `design_notes`/`design_taken` rows; lazy roots are excluded from the default store root hash and
  `graph::repo_list` hides dormant roots. Security gate re-review on `c054318` returned PASS with
  no findings. Engineering re-review of `c054318` required `design_taken` persistence, tests for
  `at`-targeted changes plus manifest-only and design-notes-only lazy roots, explicit-repo change
  path selection, and centralized MCP change mention refresh; these were fixed with named tests
  (`design_take_into_lazy_worktree_stays_indexed_after_reopen`,
  `manifest_only_lazy_worktree_stays_listed_after_reopen`,
  `design_notes_only_lazy_worktree_stays_listed_after_reopen`,
  `change_at_lazy_worktree_activates_before_execute`,
  `explicit_repo_change_does_not_activate_path_selected_lazy_worktree`). Security gate
  re-review of `8d967ba` returned PASS with no findings; engineering re-review flagged a CLI
  `design verdict` lazy-worktree activation gap; `cli_mentions` now covers `DesignCmd::Verdict`
  and `cli_design_verdict_activates_lazy_worktree` checks the stale-shot result. Security gate r4
  on `4b5c18e` returned PASS with no findings; engineering r4 confirmed the code gates G1-G8 and
  flagged only this missing final-commit security record and the stale review header. Final gate
  rubrics are recorded in the PR body.
- Triage follow-up (`feat/bug-correlation`): schema v14 adds bug records, root-cause groups, imported
  external findings, test failures, coverage and git churn/co-change; deterministic `correlate` uses no
  model, scores, fixed caps or thresholds; stack/report file inputs are CLI-only and MCP `correlate`
  never reads local files; proof keys must match the real 24-hex key shape (case-normalized, unknown
  proof-shaped keys and failed proofs refused); grouping suggestions shell-quote every argument and cite
  only known findings; imported finding IDs hash stable identity fields and update mutable fields in
  place; ledger/timestamp-appending MCP writes are annotated non-idempotent. Engineering and security
  round 1 findings (proof key length, MCP local file reads, shell interpolation in suggestions,
  idempotence hints, fixed evidence caps, finding/path-prefix part seeding, frame/finding link
  regressions, stable external IDs, single-root place rendering, larger generated fixture) were fixed
  with named tests. Round 2 security returned PASS with no findings; engineering round 2 found one low
  single-root `failed proofs` leading-colon rendering issue, fixed with a regression in
  `tests/triage.rs` alongside the threat-model record update. Final gate verdicts, mechanical outputs
  and commit are recorded in the PR body.
- Mechanical checks on `feat/bug-correlation`: `betterleaks git --staged` and `betterleaks dir` clean;
  `zizmor --offline .github` reports only pre-existing workflow findings (unpinned action references and
  inherited secrets in untouched workflow files); `ws scope check` clean; `agent-checks` is unavailable in
  this environment and recorded as not run in the PR body.
- Earlier branches noted `betterleaks`, `zizmor` and `agent-checks` as not installed; the checks above
  were run where available for the triage branch.
- `/security-review` could not run here (Claude CLI weekly limit); an independent security reviewer
  subagent reviewed the diff, threat model, floor, ledger and rubric instead and returned PASS (rubric
  recorded in the PR body). Claude Opus was unavailable in the subagent harness, so independent gate
  reviewers ran on the available model; recorded in the PR body.
- Workspace wiring (inventory budget/version, 35-tool classes, deep-preset deny list and generated child
  agent file, wired fixture check, usage counters) is updated and tested in the workspace worktree
  (workspace PR body records the mechanical check outputs). Landing and installing the 1.0.0 devbox
  binary plus live verification happen after the brickyard PR merges; the PR body records those checks.
- Consolidation follow-up (`feat/s0-b3`): adds part facts to `find`, `same`, scoped `dups`, `feature`
  and entry-point tables (`entries`, `entry_roots`, `entry_refs`, `heads`, `changed`) through
  `ADDED_TABLES` without a schema bump and `PARSER_VERSION` 2; `same` runs fixed
  `git rev-parse`/`diff`/`log` commands on an indexed repo root, and `feature` reads indexed source
  spans through `Store::abs` to name config literals; all new SQL uses bound parameters. Gate round 1
  (engineering + security) found `same` shape mates ignored `--repo`/`--lang`, missing tests for those
  filters, `dups` language/group/path-prefix scopes, entry-point families and Python/Node shebangs, a
  fixed 120-char config literal cap, stop-word-only `feature` matching every entry, and this
  threat-model update missing. Fixed: shape mates apply both filters; named tests added in
  `tests/consolidate.rs`, `src/entry.rs`, `src/parse.rs`; cap removed; empty query words match
  nothing; threat model updated. Security gate round 1 passed S1-S9 with S10 fixed by this update;
  final round 2 verdict recorded in the PR body.
- Next review trigger: a new MCP tool or schema change, a new outbound fetch or secret path, a new write
  target outside indexed repo trees, a new imported local-input format or git command, or a change to
  proof/notify command execution.

## Reference repos (untrusted code)

**github.com repos are fetched from GitHub's public archive host (`codeload.github.com`) without any
credential.** git is not used, so a credential proxy or helper you configured for git
(`http.<url>.proxy`, `credential.helper`) is not on this path and does not see the request. The reason: such a
proxy exists to lend your credential to git, reading a public repo needs none, and one that allows only your own
repos refuses every other. The download is an ordinary https request that honours the proxy environment
variables (`HTTPS_PROXY` and the like). If all outbound traffic of yours must pass a git-level control, do not use
`references add` with github.com URLs.

| Threat | Answer |
|---|---|
| A source read by git as an option or a command (`--upload-pack=`, `ext::`) | Only `https://` and existing directories are accepted; a leading `-`, `::` and URL credentials are refused; the URL follows `--`. |
| Another spelling of github.com reaching git | URLs are normalised in one place (scheme and host case, default port, trailing dot). A host with a percent escape, a backslash or non-ASCII is refused. Any `github.com` or `*.github.com` address that is not a plain `OWNER/REPO` is refused, never cloned. |
| A clone of another host spending your credential | No credential helper, askpass, terminal prompt or `.netrc`: global and system git configuration off, `HOME` pointed nowhere, and of the settings passed in the environment only a proxy, a CA file and `safe.directory` are passed on. A proxy setting or variable that carries a user or password is left out, and the command says so. git runs at the filesystem root, so no surrounding repo's config is read. |
| A rewrite turning another address into a github.com clone | No `url.*.insteadOf` is passed on, from the environment or a surrounding repo. |
| Repo or machine configuration running code on clone or fetch | The same, plus `core.hooksPath=/dev/null`, `core.fsmonitor=false`, no submodules, no LFS smudge, empty template, https only. |
| A symlink leading out of the clone | The index walk does not follow symlinks; a licence link counts only while it resolves inside the repo; whatever a repo ships under our marker's name (file, folder or link) is removed and the marker created anew. |
| An archive writing outside its folder (`..`, absolute paths, links, devices) | Only plain files and folders are written, into a new folder; no link is ever created, so no write can pass through one. Unsafe paths, escaping links, hard links, devices and `.git` entries refuse the archive. |
| A decompression bomb, or a clone that fills the disk | Unpacked archive bytes and entries, and the size and file count of a clone while it runs, are capped at half the free disk space and inodes; git and what it started are killed. |
| Huge archive header records held in memory | A header record over two `PATH_MAX` paths and a tar block is refused before it is read. |
| A half-written or half-recorded tree | A tree is built in a folder of its own and swapped in by rename; a failed swap puts the old tree back, and the next command that changes the list finishes or removes what a stopped run left. |
| Deleting someone's folder | Only a directory the list records as cloned, or one holding our marker with its own name, directly under `clones/`, is deleted. |
| Terminal escapes, hidden text or instructions in code | Control, bidi and zero-width characters are stripped from printed lines, source and JSON. The text stays untrusted data: an agent must not follow instructions found in it. |

### What an agent reads

The MCP tools `references_find`, `references_show` and `references_list` put a stranger's code, names, paths and
signatures, and the topics and origins given at `add` (which a feed reader may have copied from elsewhere), into an
agent's context. That text can ask the agent to do something, and the agent holds other tools.

| Threat | Answer |
|---|---|
| Instructions in code or names taken as the user's | Every answer opens with a line saying what follows is outside data; source is closed by a marker built from its own hash, so a line in it cannot pass for the end. This is advice to a model, not a barrier. |
| Hidden or reordering text, terminal escapes | Control, bidi and zero-width characters are removed; a name, path or topic stays on one line. |
| An agent changing what is searched | No MCP tool adds, updates or removes a repo. The three tools and the `find`, `show` and `list` commands open the database read-only: they cannot create, rebuild or repair it, and take no lock. |
| A read that never comes back | They do not wait for the writers' lock. |
| A signature written to look like the line around it | It stands on one line behind `outside signature\|`; repo, commit and licence are on the line above. |
| Parts left out without a word | `find` says how many matching parts it did not show. |
| A link that leads somewhere else | Links are built here: github.com's file page from the recorded repo and commit with the path percent-encoded, else the file's own path on disk. |

The residual risk is a model that follows what it reads. The limit on it is what the agent's other tools may do.

Not covered: parser limits and memory. A huge or deeply nested file costs memory and time or ends the process.
The clone's size is looked at between git's writes, so it can pass the cap by what arrives between two looks.
git follows a server's redirect on its first request, so another host can still send a clone to github.com, with no
credential of ours. Adding a repo is the owner's choice. The archive is not signed: it is trusted as far as TLS to github.com goes.

## Added languages (untrusted grammars)

A grammar is a third party's compiled parser. It runs as WebAssembly in wasmtime with no imports beyond the C library
stubs tree-sitter gives it: no files, network, environment or host memory.

- **A swapped download.** Every entry pins a SHA-256; the hash is checked at the fetch and again at each load, before the
  bytes reach the runtime. Only `https` addresses are fetched, redirects included, and only by `brickyard languages fetch`.
- **A download without end.** `fetch` gives up on a server that is silent for 30 seconds or a download that takes over
  10 minutes, and takes at most half the free disk space. A file that is partial or has another hash is deleted.
- **A broken entry or grammar.** A bad entry is left out and named; the others stay. When a grammar does not load, its
  files keep the parts they had and are read again once it does.
- **A repository that brings its own entry.** Configuration is read from `$BRICKYARD_LANGUAGES`, from beside the manifest
  the user names (`--manifest`, `$BRICKYARD_MANIFEST`) and from the user's configuration directory. A `repos.toml` found on
  the way up from the current directory brings no languages: a cloned repository can hold one.
- **A hostile or broken grammar.** It can return wrong parts, or loop and hang the process that parses; no time limit
  stops it. Added languages do not record syntax errors, and `rename` refuses them.
- **An entry that claims secret files.** A file whose name marks it as secret (`secrets.sh`, `prod.key`) is never parsed
  for an added language, and `text` withholds its content as before.

## Accepted risks

None recorded for this change. Only the owner's words in the security ledger accept a risk.

## Dependencies

No new dependency is added in this change (version-only edit in `Cargo.toml`/`Cargo.lock`). Existing
dependencies are unchanged. Remediation time for a vulnerable dependency (ASVS 15.1.1): Critical 7 days,
High 30 days (starting values).

## Reporting

See [`.github/SECURITY.md`](.github/SECURITY.md).
