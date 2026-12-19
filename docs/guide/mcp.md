---
title: "MCP server"
description: "Run brickyard as an MCP server over stdio: code and design search, checked change requests, executable codex rules, shared coordination, proof-backed campaigns and board notifications."
order: 5
section: "Reference"
---

## Start the server

```bash
brickyard mcp --root /path/to/repo
# or one store across every active personal/infra repo:
brickyard mcp --manifest /path/to/repos.toml
```

The server speaks MCP over stdio. It takes the same global options as the other commands (`--root`, `--db`,
`--manifest`), described in [Reference](reference.md). Its instructions to the client tell agents to call `find` before
writing a function, call `rules` and `audit`/`context` before changing code, change code through `edit`, `add`,
`replace`, `rename`, `delete` and `move` instead of hand edits, coordinate through `claim`/`claims`/`release`/`ledger`,
and plan mechanical campaigns with `campaign_plan`/`campaign_apply` plus `proof`.

Every tool carries truthful MCP annotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) and
an input schema with `additionalProperties: false`, so unknown arguments are rejected.

## Client configuration

Add this to the MCP servers of your client, with the path of the repository you want indexed:

```json
{"command": "brickyard", "args": ["mcp", "--root", "/path/to/repo"]}
```

`brickyard` must be on the `PATH` of the client. `cargo install --path .` puts it in Cargo's bin directory (see
[Quickstart](quickstart.md)).

## Tools

Every tool refreshes the index before it answers (except that `--no-refresh` only applies to the CLI; MCP tools always
refresh). Output is the same text as the command line prints. If something fails, the tool returns text that starts with
`error: ` and the message.

### Code queries

| Tool | Arguments | Meaning |
|---|---|---|
| `find` | `query` (required), `kind`, `lang`, `repo`, `limit` | Find existing parts by what they do before writing code. One line per part: `[repo:]path:lines kind name signature`. |
| `show` | `at` (required) | Print the current source of one part by `path:line` or name. |
| `dups` | `all` | Groups of same-shape parts, most duplicated lines first. |
| `map` | `target` | Modules, units and imports/calls/tests edges of a repo or path prefix; each edge marked `exact` or `by-name`. |
| `refresh` | none | Re-index changed files now and report counts. |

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
| `audit` | `target`, `severity` | Run deterministic checks over a repo, path prefix or the whole store. Returns stable-ID findings with facts and one next step. |
| `context` | `target` (required) | Compact task/path context: matching rules, related parts and relevant or top open findings. |
| `waive` | `finding`, `reason`, `until` | Record a waiver with a reason (optional expiry date or epoch). Invariants cannot be waived. |

### Coordination and campaigns

| Tool | Arguments | Meaning |
|---|---|---|
| `claim` | `scope`, `agent`, `reason`, `ttl` | Claim a capability, finding or canonical part with a lease and reason. |
| `release` | `scope`, `agent` | Release your claim. |
| `claims` | none | List active claims and expiries. |
| `ledger` | `limit` | Shared ledger of applied changes, refusals, waivers, claims and campaign events. |
| `proof` | `repo`, `command`, `no_cache` | Run a repository proof command cached by tree content hash and command. |
| `notify` | `target`, `dry_run` | File one board item per new invariant/policy finding via `BRICKYARD_BOARD_CMD`; already-filed findings are deduplicated. |
| `campaign_plan` | `name`, `rename` (`OLD=NEW`) or `rule`, `target`, `proof` | Plan a deterministic rewrite campaign across trees with conflicts and proof requirements. |
| `campaign_apply` | `name`, `allow_unproven`, `dry_run` | Apply tree by tree with rollback on refusal or proof failure; behavior-changing items without proof stay `unproven` unless allowed. |
| `campaign_status` | `name` | Show campaign items, proof requirement and statuses, or list campaigns. |
| `campaign_pause` | `name` | Pause a campaign so apply refuses until resumed. |
| `campaign_resume` | `name` | Resume a paused campaign. |

### Design domain

| Tool | Arguments | Meaning |
|---|---|---|
| `design_stats` | none | Design index counts by kind, level and source, plus ui-gate approvals. |
| `design_find` | `query`, `kind`, `repo`, `limit` | Find design tokens, components, patterns and rules by words, ranked by text match then facts. |
| `design_show` | `at` | Show one design part by name with its facts and copy count. |
| `design_map` | `target` | Map design levels (tokens, components, patterns) for a product or path. |
| `design_dups` | `kind` | Duplicate design parts across products by shape, with facts. |
| `design_same` | `query`, `kind` | Every implementation of one capability grouped by shape. |
| `design_guard` | `files`, `receipt` | Check changed/staged files for a new design part copying an existing one; a miss receipt lets it pass. |
| `design_take` | `part`, `into`, `brief` | Place a component/token into a product, or print a porting brief. |
| `design_verdict` | `target`, `all` | Show ui-gate records, verdicts and shots as evidence edges with fresh/stale status. |

## Check that it works

Ask your client to list the server's tools. You should see 35 tools covering the groups above. A call to `find` returns
lines like `path:start-end kind name  signature`; `rules` lists `validity.syntax [invariant]`. If the server does not
start, see [Troubleshooting](troubleshooting.md).
