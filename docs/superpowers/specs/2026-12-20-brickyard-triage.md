# Brickyard triage, bug correlation and agent-checks boundary

Status: slices T1–T4 built, 2026-12-20. Extends `2026-12-19-brickyard-codex.md`.

Owner direction: improve brickyard and agent-checks so agents can find, understand and safely change code;
investigate failures by deterministic correlation, not by adding a model to the hot path.

## How brickyard and agent-checks combine

Keep the two tools separate and share artifacts instead of duplicating rule engines.

| Concern | Owner | Why |
|---|---|---|
| Diff-line rules, style/security/typo checks, changed-line coverage, PR change records and in-toto verification | **agent-checks** | Fast, language-local checks on the lines a change added; useful in hooks, lefthook and GitHub Actions without a workspace index. |
| Workspace index, parts, call/import/test graph, duplicate shapes, codex findings, proofs, ledger, bug records, correlation | **brickyard** | Needs the whole repository/workspace, cross-repo facts and history; owns durable facts and triage state. |

Shared contract: finding JSON and proof status, not shared databases or rule implementations.

1. **agent-checks -> brickyard**: `agent-checks check --format json` output is imported with
   `brickyard findings import agent-checks FILE --repo NAME`. Imported findings get stable IDs, remain external facts
   (not brickyard waivers), and are attached to paths so `correlate` and codex context can see them.
2. **brickyard -> agent-checks**: brickyard records the change scope and proof/check results; a PR's change record
   (`Spec`/`Claim`/`Checks`/`Scope`/`Risk`/`Agent`) can cite those proof keys. `agent-checks change-record` continues
   to enforce the PR body, and `verify-record` validates the in-toto statement and pass status.
3. Do not copy agent-checks rules into codex or reimplement brickyard's graph in agent-checks. Add a new rule in the
   checker that owns its inputs; expose its output as findings to the other.

## First slice (built 2026-12-20)

Schema v13 adds:

- `external_findings`: stable source-scoped finding IDs, rule, level (`error`/`warn`/`allowed`), repo, path, line,
  text, detail, message, timestamp.
- `bugs`: stable `bug-...` ID, title, symptom, repro, stack trace, status, repo/path, fix proof, timestamps.
- `bug_links`: typed links from a bug to paths, findings, stack frames and parts.

CLI and MCP:

- `brickyard bug add/list/show/close` and MCP `bug_add`, `bug_list`, `bug_show`, `bug_close`.
- `brickyard findings import/list` and MCP `findings_import`, `findings_list`.
- `brickyard correlate [TARGET] [--repo NAME] [--stack FILE|-]` and MCP `correlate`.

Deterministic correlation input: a bug, finding ID/prefix, stack trace text/file, path or path prefix. Stack parsing
handles Python tracebacks and common `file.ext:line`/`(line)` frames. Output prints only stored evidence: resolved
frames, exact parts, callers, tests, duplicate-shape siblings, open codex findings, imported findings, recent ledger
entries for touched files/findings, failed proofs for touched repos, and related bugs sharing a file/finding/part/stack
frame. No scores and no model calls; all matched evidence is printed with no fixed caps or thresholds. `bug close --proof`
refuses a recorded failed proof key or an unknown proof-shaped 24-hex key (matching keys are case-normalized).
Finding/path-prefix targets seed parts for every matched file, and every resolvable bug stack frame is linked/used even
when `--path` is also given. External finding IDs hash stable identity fields (source, rule, repo, path, line plus a
checker ID or ordinal), so re-imports update mutable fields in place. Stack/report file inputs are CLI-only; MCP
`correlate` accepts raw stack text and never reads local files. Grouping suggestions shell-quote every argument and only
cite known findings; ledger/timestamp-appending MCP writes are annotated non-idempotent.

Tests: `tests/triage.rs` covers import stability/filtering and in-place updates, bug lifecycle/proof-key refusal and
uppercase normalization, stack-frame/part links, stack/path correlation evidence, finding and path-prefix seeds,
untrusted suggestion quoting, and uncapped suggestions/co-change/ledger/proofs; `tests/mcp.rs` covers strict schemas,
truthful annotations, MCP file-input rejection and append behaviour; CLI/MCP wiring is covered end to end.

## T2–T4 (built 2026-12-20)

Schema v14 adds `bugs.group_id` and the tables `root_cause_groups`, `root_cause_members`, `test_failures`, `coverage`,
`file_history` and `file_cochange`.

- **T2 root-cause groups:** `brickyard group create/add/label/show/list` and MCP `group_create`, `group_add`,
  `group_label`, `group_show`, `group_list`. Status is `candidate`, `confirmed` or `rejected`; proof keys are validated and
  failed proofs refused. `bug show` and `correlate` print groups; `correlate` suggests groups from bugs sharing an explicit
  part link or finding without merging symptoms.
- **T3 fix attachment and regression gaps:** `bug close --part PATH:LINE` links changed parts and stack frames link their
  parts (also without explicit `--part`); proofs are recorded on the bug. `correlate` matches relative paths across
  clone/worktree roots, resolves absolute frames to the owning root, propagates historical bugs by path, seeds every
  part of path-prefix/finding targets, and prints `regression gaps` for matched parts with no test edge.
- **T4 test, coverage and history facts:** `tests import FILE|-` parses JUnit XML/JSON failures; `coverage import FILE|-`
  parses LCOV or simple JSON lines; `history refresh [--repo NAME] [--limit N]` caches git churn and co-change pairs.
  `correlate` prints all failing tests touching files/parts/test edges, coverage notes and uncovered lines (`coverage gaps`),
  and `history`/`co-change` facts without fixed caps or thresholds. MCP tools: `tests_import`, `coverage_import`,
  `history_refresh` (50 tools total); writes that append ledger rows or timestamps are annotated non-idempotent.

Tests: `tests/triage.rs` covers group suggestions/labels/proof refusal and casing, clone propagation with part links and
regression gaps, frame-derived part links, JSON/JUnit test failures, LCOV/JSON coverage, git churn/co-change, uncapped
evidence, safe suggestion quoting, finding/path-prefix parts and CLI/MCP wiring.

## Slice definitions

| Slice | Builds | Check |
|---|---|---|
| T2 | Root-cause groups: shared `group_id`/`related[]` across bugs and findings, confirmed/rejected labels with proof keys, grouping suggestions based on explicit shared evidence | Two bugs sharing one part/finding can be labelled same root cause without merging their symptoms; label changes persist and print in `bug show`/`correlate` |
| T3 | Fix/proof attachment and regression gaps: link a fix proof and changed parts to closed bugs, propagate open bugs to clone/worktree paths, report whether a regression test reaches the buggy part | Closing a bug with proof updates the record; a clone of the file shows the historical bug; `correlate` warns when no test edge reaches the part |
| T4 | Structured test inputs: parse per-test failures and simple coverage reports into facts, correlate failing tests with parts/frames and existing bugs; optional git churn/co-change facts for hotspots | Fixture test report links failing test -> part -> bug; co-change facts derive from local git history with no fixed thresholds |

Keep all facts queryable, stable-ID and printable; add a rule only where a deterministic check has a clear owner.
