---
title: "MCP server"
description: "Run brickyard as an MCP server over stdio: code and design search, checked change requests, executable codex rules, shared coordination, proof-backed campaigns and board notifications."
order: 5
section: "Reference"
---

## Start the server

```bash
brickyard mcp --root /path/to/repo
# or one store across every personal/infra repo that is not archived:
brickyard mcp --manifest /path/to/repos.toml
```

The server speaks MCP over stdio. It takes the same global options as the other commands (`--root`, `--db`,
`--manifest`), described in [Reference](reference.md). Its instructions to the client tell agents to call `find` before
writing a function, call `rules` and `audit`/`context` before changing code, record bugs with `bug_add` and investigate
them with `correlate`, group shared root causes with `group_create`/`group_label`, import diff-check findings with
`findings_import` instead of duplicating their rules, import failing tests, coverage and git history with
`tests_import`/`coverage_import`/`history_refresh`, change code
through `edit`, `add`, `replace`, `rename`, `delete` and `move` instead of hand edits, coordinate through
`claim`/`claims`/`release`/`ledger`, and plan mechanical campaigns with `campaign_plan`/`campaign_apply` plus `proof`.
The instructions name only the tools the server offers.

### Fewer tools

A client loads the description of every tool it is offered into each session. `--tools` takes `all` (the default) or
group names joined by commas; a tool outside them is neither listed nor callable, and an unknown group is an error.

```bash
brickyard mcp --tools core
brickyard mcp --tools core,write,design
```

| Group | Tools |
|---|---|
| `core` | `find`, `show`, `callers`, `edit`, `audit` |
| `read` | `text`, `map`, `dups`, `same`, `feature`, `refresh` |
| `write` | `add`, `replace`, `rename`, `delete`, `move` |
| `checks` | `rules`, `context`, `waive`, `notify` |
| `references` | `references_find`, `references_show`, `references_list` |
| `coordination` | `claim`, `release`, `claims`, `ledger` |
| `campaigns` | `campaign_plan`, `campaign_apply`, `campaign_status`, `campaign_pause`, `campaign_resume`, `proof` |
| `triage` | `bug_add`, `bug_list`, `bug_show`, `bug_close`, `correlate`, `findings_import`, `findings_list`, `group_create`, `group_add`, `group_label`, `group_show`, `group_list`, `tests_import`, `test_result`, `coverage_import`, `history_refresh` |
| `design` | `design_stats`, `design_find`, `design_show`, `design_map`, `design_dups`, `design_same`, `design_guard`, `design_take`, `design_verdict` |

Every tool carries truthful MCP annotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) and
an input schema with `additionalProperties: false`, so unknown arguments are rejected. Triage tools that append ledger
rows or refresh timestamps (`bug_add`, `bug_close`, `group_create`, `group_add`, `group_label`, `findings_import`,
`tests_import`, `coverage_import`, `history_refresh`) are marked non-idempotent. `correlate` never reads local files:
`stack` is raw stack trace text, and files are read only by the CLI.

## Client configuration

Add this to the MCP servers of your client, with the path of the repository you want indexed:

```json
{"command": "brickyard", "args": ["mcp", "--root", "/path/to/repo"]}
```

`brickyard` must be on the `PATH` of the client. `cargo install --path .` puts it in Cargo's bin directory (see
[Quickstart](quickstart.md)).

## Tools

`find`, `show` and `callers` answer from the index, check the files they name and leave the rest to a background
process; such an answer ends with `index checked … ago` (see [How current an answer is](reference.md#how-current-an-answer-is)).
`text` reads the files themselves. The other tools refresh the index before they answer; `--no-refresh` applies to the
CLI only. Output is the same text as the command line prints. If something fails, the tool returns text that starts with
`error: ` and the message.

### Code queries

| Tool | Arguments | Meaning |
|---|---|---|
| `find` | `query` (required), `kind`, `lang`, `repo`, `limit` | Find existing parts by what they do before writing code. One line per part: `[repo:]path:lines kind name signature`. |
| `show` | `at` (required), `also`, `ref`, `findings` | Print parts, files and line ranges: a name, `path`, `path:line`, `path:from-to` or `path:name`. `also` answers more targets in the same call; `ref` reads a commit; codex findings only with `findings`. |
| `text` | `literals` (required), `repo`, `path`, `ignore_case`, `ref`, `all` | Lines of the git-tracked and new text files that hold any of the literals, under the part, heading or key around each; `ref` searches a commit. |
| `callers` | `name` (required), `repo`, `all` | Parts that call or use a name, marked `exact` or `by-name` (mentions from other languages and scripts included), and the files (tests apart) that import its module. Ends with what was searched. |
| `dups` | `all`, `page` | Groups of same-shape parts, most duplicated lines first: totals and one page. |
| `map` | `target`, `page` | Modules, units and imports/calls/tests edges of a repo or path prefix; each edge marked `exact` or `by-name`. |
| `refresh` | none | Re-index changed files now and report counts. |

### Taking code

| Tool | Arguments | Meaning |
|---|---|---|
| `take` | `parts` (required), `into` (required), `dry_run`, `own`, `allow_copyleft`, `allow_unresolved`, `without`, `tests`, `references`, `example`, `json` | Copy parts with what they need, their packages, tests and licence into a project, as [`take`](reference.md#take) does; the answer is the same as on the command line. `own` is `copy` or `depend`; `references` takes from the reference store. An `example` is noted and not run. |

### Checked change requests

These change code through the change plane instead of hand edits: syntax errors, duplicate-shaped new parts and unsafe
deletes/moves refuse with nothing written. A refusal names the cause and the existing part; an applied request answers
with changed/add/removed parts, `callers`, `tests`, refreshed index counts and open codex findings. `receipt` passes a
guard with a recorded reason; `dry_run` validates and reports without writing.

| Tool | Arguments | Meaning |
|---|---|---|
| `edit` | `path`, `old`, `new`, `replace_all`, `receipt`, `dry_run`, `agent`, `repo` | Replace exact text in a file. |
| `add` | `path`, `source`, `after`, `receipt`, `dry_run`, `agent`, `repo` | Create a file, or insert source after a part. |
| `replace` | `at`, `source`, `receipt`, `dry_run`, `agent` | Replace one whole part by address. |
| `rename` | `at`, `new`, `dry_run`, `agent` | Rename one part and update its exact callers/imports. |
| `delete` | `at`, `receipt`, `dry_run`, `agent` | Delete one part; callers refuse unless a receipt explains why they are safe. |
| `move` | `at`, `path`, `receipt`, `dry_run`, `agent` | Move one part to another file in the same tree. |

### Executable codex

| Tool | Arguments | Meaning |
|---|---|---|
| `rules` | none | List executable rules with ID, severity (`invariant`, `policy`, `preference`, `fact`), check and next step. |
| `audit` | `target`, `severity`, `page` | Run deterministic checks over a repo, path prefix or the whole store. Returns totals and one page of stable-ID findings with facts and one next step. |
| `context` | `target` (required) | Compact task/path context: matching rules, related parts and relevant or top open findings. |
| `waive` | `finding`, `reason`, `until` | Record a waiver with a reason (optional expiry date or epoch). Invariants cannot be waived. |

### Bug triage and correlation

Bug records are durable triage facts in the store, not model calls. `correlate` prints deterministic evidence from the
index and existing findings; imported checker findings keep stable IDs but remain facts from that checker, not codex
waivers.

| Tool | Arguments | Meaning |
|---|---|---|
| `bug_add` | `title` (required), `symptom`, `repro`, `stack`, `repo`, `path`, `findings` | Record a bug with an optional stack trace, path and linked finding IDs; returns a stable bug ID. Every resolvable stack frame becomes a frame link even with a path. |
| `bug_list` | `status` | List bugs; `open` by default, or `closed`/`all`. |
| `bug_show` | `id` (required) | Show one bug with symptom, repro, stack trace, links, groups and fix proof. |
| `bug_close` | `id` (required), `proof`, `parts` | Close a bug with a proof key or note and optional changed parts; refuses a recorded failed proof. |
| `group_create` | `title` (required), `bugs`, `findings` | Create a root-cause group from explicit bug/finding members; starts `candidate`. |
| `group_add` | `id` (required), `bugs`, `findings` | Add bugs/findings to a group. |
| `group_label` | `id` (required), `status` (required), `proof` | Label a group candidate/confirmed/rejected with an optional proof key; refuses a failed proof. |
| `group_show` | `id` (required) | Show one group with status, proof and members. |
| `group_list` | `status` | List root-cause groups by status. |
| `tests_import` | `json` (required), `repo` | Import JUnit XML or JSON per-test failures, or a runner's `results` rows. |
| `test_result` | `test` (required), `repo`, `reads` | Did a test already pass, what did it read and cost, why would it run again. |
| `coverage_import` | `json` (required), `repo` | Import LCOV or JSON line coverage. |
| `history_refresh` | `repo`, `limit` | Refresh git churn and co-change facts from local history. |
| `correlate` | `target`, `repo`, `stack` | Correlate a bug, finding ID/prefix, indexed path/path prefix or raw stack trace text with exact parts, callers, tests, regression gaps, findings, duplicate-shape siblings, failing tests, coverage gaps, churn/co-change, ledger history, failed proofs, groups/suggestions and related bugs across clones. Never reads local files; `stack` is raw text. |
| `findings_import` | `source` (required), `json` (required), `repo` | Import findings from another checker's JSON report, without duplicating its rules. |
| `findings_list` | `source`, `repo`, `path` | List imported external findings with IDs, level, rule and place. |

### Coordination and campaigns

| Tool | Arguments | Meaning |
|---|---|---|
| `claim` | `scope`, `agent`, `reason`, `ttl` | Claim a capability, finding or canonical part with a lease and reason. |
| `release` | `scope`, `agent` | Release your claim. |
| `claims` | none | List active claims and expiries. |
| `ledger` | `limit` | Shared ledger of applied changes, refusals, waivers, claims and campaign events. |
| `proof` | `repo`, `command`, `no_cache` | Run a repository proof command cached by tree content hash and command. |
| `notify` | `target`, `dry_run` | File each new invariant/policy finding once by running the shell command in `BRICKYARD_BOARD_CMD` (it gets `BRICKYARD_FINDING_ID`, `BRICKYARD_FINDING_TITLE`, `BRICKYARD_FINDING_BODY`); refuses when unset, `dry_run` excepted. |
| `campaign_plan` | `name`, `rename` (`OLD=NEW`) or `rule`, `target`, `proof` | Plan a deterministic rewrite campaign across trees with conflicts and proof requirements. |
| `campaign_apply` | `name`, `allow_unproven`, `dry_run` | Apply tree by tree with rollback on refusal or proof failure; behavior-changing items without proof stay `unproven` unless allowed. |
| `campaign_status` | `name` | Show campaign items, proof requirement and statuses, or list campaigns. |
| `campaign_pause` | `name` | Pause a campaign so apply refuses until resumed. |
| `campaign_resume` | `name` | Resume a paused campaign. |

### Design domain

| Tool | Arguments | Meaning |
|---|---|---|
| `design_stats` | none | Design index counts by kind, level and source, plus approvals from UI review records. |
| `design_find` | `query`, `kind`, `repo`, `limit` | Find design tokens, components, patterns and rules by words, ranked by text match then facts. |
| `design_show` | `at` | Show one design part by name with its facts and copy count. |
| `design_map` | `target` | Map design levels (tokens, components, patterns) for a product or path. |
| `design_dups` | `kind` | Duplicate design parts across products by shape, with facts. |
| `design_same` | `query`, `kind` | Every implementation of one capability grouped by shape. |
| `design_guard` | `files`, `receipt` | Check changed/staged files for a new design part copying an existing one; a miss receipt lets it pass. |
| `design_take` | `part`, `into`, `brief` | Place a component/token into a product, or print a porting brief. |
| `design_verdict` | `target`, `all` | Show UI review records (verdicts and screenshots) of design parts, and whether each screenshot is out of date. |

### Reference repositories

Public repositories added with `brickyard references add` (see [reference](reference.md#references)): for the question
how others solved something, before building it or choosing an approach. Read-only; adding, updating and removing stay
on the command line. These tools do not refresh, and every answer opens by saying that what follows is outside data.

| Tool | Arguments | Meaning |
|---|---|---|
| `references_find` | `query` (required), `topic`, `repo`, `lang`, `limit` | Parts by what they do, the best of each repo first, each with repo, commit, licence, topics and a link to the file. |
| `references_show` | `at` (required) | Source of one hit by `repo:path:line` or `repo:name`. |
| `references_list` | `topic` | The repositories, with commit, licence and topics. |

## Check that it works

Ask your client to list the server's tools. You should see 57 tools covering the groups above, or those of your `--tools` groups. A call to `find` returns
lines like `path:start-end kind name  signature`; `rules` lists `validity.syntax [invariant]`. If the server does not
start, see [Troubleshooting](troubleshooting.md).
