# Brickyard codex: executable standard, proactive audit, multiagent and campaigns

Status: slices C1-C6 built, 2026-12-19. Extends `2026-12-19-brickyard-change-requests.md` (the change
plane) and `2026-12-13-brickyard-v2-construct.md` (facts, blueprints, guard/take/promote). Owner's direction:
an executable codex with rules that can fail, proactive findings, multiagent coordination, and proof-backed
bulk rewrites across projects so code is cheaper, predictable, faster, valid and stable.

## The loop

1. **Codex**: rules are tools that check facts, not prose wishes. Each rule has an ID, a severity, a scope,
   a deterministic check, a concrete fix, and a waiver policy.
2. **Audit**: run codex rules against the store and produce findings with stable IDs and printed facts.
3. **Proactive context**: findings and relevant rules arrive where the agent acts (`context`, `show`,
   `change` results, MCP descriptions).
4. **Change plane**: writes go through change requests (tree-aware transactions, validation, atomic commit,
   refreshed store and impact feedback).
5. **Coordination**: shared facts, claims/leases, cross-tree duplicate guard and ledger make parallel agents
   additive, not conflicting.
6. **Campaigns**: deterministic, proof-backed rewrites across trees; behavior-changing edits need proofs or
   review and stay labelled `proven` or `unproven`.
7. **Prevent regression**: blueprint/canonical part updated and checks run after every change and campaign.

## 1. Executable codex

A rule is data with a stable version:

| field | meaning |
|---|---|
| `id` | dotted stable ID, for example `validity.syntax`, `reuse.duplicate-shape`, `proof.untested-callers`, `structure.import-cycle` |
| `title` | what the rule requires |
| `why` | short reason (optional in compact output) |
| `scope` | repo, path, module, language, part kind |
| `severity` | `invariant` (never waive), `policy` (waive with reason, gateable), `preference` (fix or waive with reason), `fact` (informational) |
| `check` | deterministic implementation: store query, graph query, parser pass, blueprint diff or external proof command |
| `fix` | one next step or campaign hint |
| `waiver` | who may waive, reason required, optional expiry/review |

Rules are versioned with the codex. Agents cannot silently weaken them; tightening and new versions go
through owner review. A rule that never fires or is always waived is reviewed and either relaxed or removed.
Comparisons use the blueprint or the repo's own distribution, never a fixed magic threshold.

Rule families:

- **Validity**: parser syntax errors, unresolved imports/callers, build/type/test proofs where configured;
  invariant: no request may leave a checked tree invalid.
- **Reuse**: same-shape and same-behaviour duplicate groups, canonical part exists, take/promote instead of
  writing another copy.
- **Structure / blueprint**: intended modules, allowed levels, dependency direction, cycles, entry points and
  reach, ownership, public surface, feature containment. The blueprint is intended architecture; the store
  map is actual architecture; audit prints the diff.
- **Test proof**: parts tests actually reach, untested callers, entry points without a test path, tests that
  reach nothing, changes without proof.
- **Changeability / dynamism**: blast radius, fan-in/fan-out, high-callers with no tests, high-churn
  hotspots, dead/unreferenced parts, repeated hardcoded limits/hosts/paths defined by a rule.
- **Design/taste**: the existing design domain/tokens/components/taste ledger is one codex family, not a
  separate system.

Rules are checks that exit non-zero (or return an explicit failure in MCP); audit exits 1 while open
findings remain under the selected filter.

## 2. Findings and health facts

The actionable unit is a finding, not a vanity score:

```
finding {
  id: stable hash of rule + anchor
  rule: id@version
  severity
  repo/path/place
  message + printed facts (callers, tests, copies, churn)
  fix / campaign hint
  waiver: none | reason + expiry
}
```

Health is a set of facts measured against the blueprint or the repo's own distribution:

- **Validity**: checked / proven / unknown files and trees.
- **Reuse**: share of new parts taken vs written; copy groups; duplicated lines.
- **Structure**: boundary violations, cycles, orphan entry points, dead code.
- **Proof**: tested reach, unproven changes, failing proofs.
- **Changeability**: high blast-radius/low-proof parts, churn hotspots, repeated fixes.

Findings are ranked by severity, then by printed facts, grouped by root cause. Output is compact: one line
per finding plus a summary; JSON is available for tools. Stable IDs make findings claimable, fixable,
waivable and trackable over time. Waivers are stored with the reason and are visible in audit output.

## 3. Proactive agents: memory lives in the store

Agents forget; the database does not. Facts must arrive where the agent acts:

- **`brickyard context <task|path>` / MCP `context`**: returns matching rules, related parts, and relevant or
  top open findings for a task or path, with a next step.
- **Inline facts**: `show` appends open findings for the part's file; `change` returns new/remaining findings
  on touched files after applying, plus existing callers/tests impact.
- **Continuous audit**: after each applied change the store refresh updates syntax facts and the next audit
  reflects the tree; `audit` runs the whole codex over a tree/repo/path/workspace.
- **Completion contract**: a task is done when the change is applied, proofs pass or are honestly marked
  unproven, and no open blocking finding on the touched scope remains without a recorded waiver. The tool
  reports this; prose reminders are not enforcement.
- **Automation**: new high-impact findings can file work or notify through the board, but only after the
  measure-first rollout below.

## 4. Multiagent: shared facts and coordination

- Every worktree has its own tree index and epoch, discovered lazily and indexed when targeted, pointed into, or already in the store. Writes stay tree-scoped.
- Audit/read can span all active trees and branches.
- **Cross-tree duplicate guard**: a newly added part is checked against main and other active worktrees too,
  so two agents do not write the same helper in parallel; the refusal names the tree/branch holding it.
- **Claims/leases**: claim a capability, finding or canonical part before implementing; claims expire and are
  released. Two agents cannot claim the same capability silently.
- **Shared ledger**: applied changes, refusals, waivers, claims and campaign state are visible, so agents
  learn what others changed without reading transcripts.
- **Shared codex**: one rule set and blueprint version; no per-agent standards. Tightening by owner review.
- **Parallel campaigns**: independent repos/trees rewrite concurrently, one transaction per tree; merged
  results rerun duplicate and codex checks.
- **Roles**: lead uses audit/claims to choose work; builders submit change requests; verifier checks proofs
  and remaining findings.

## 5. Rewrite campaigns and the honest promise

"Rewrite all code in seconds" split three ways:

1. **Recompute all facts and findings**: seconds. One incremental index, workspace queries, no model.
2. **Mechanical rewrite campaigns**: target near-instant. Deterministic transformations across trees:
   rename with exact callers, replace duplicate with canonical call, promote copies, remove dead parts,
   update deprecated patterns/imports. Simulate on an overlay, apply atomically per tree, parallel across
   trees, roll back on failure.
3. **Behavior-changing rewrite**: never blind. Needs proofs (tests, behaviour fingerprint, typecheck) or
   human/agent review; each change is labelled `proven` or `unproven`; policy decides auto-apply vs review.

Campaign lifecycle:

- `plan` from findings/rule/scope: ordered per-tree transactions, predicted edits, conflicts, proofs needed.
- `apply`: parallel independent trees; pause/resume; idempotent; conflicts refuse; per-tree rollback.
- `proof`: run affected tests/checks; cache by content hash; attach result.
- `status`: planned / applied / proven / unproven / conflict / waived.
- After a campaign: update blueprint/canonical part and prevent regression through guard/codex.

The loop is `audit -> campaign -> verify -> prevent`. Realistic promise: all projects audited in seconds;
mechanical debt planned in seconds and applied with bounded proof cost; behavior-changing rewrites fast and
safe, not magic.

## 6. Stability and rollout

- Invariants block; policy can be waived with reason; facts inform; proofs are labelled honestly.
- Applied changes are atomic and indexed; refused/conflict requests write nothing.
- No hidden formatter or model rewrite; no fixed caps or magic thresholds.
- Work/personal stores stay fenced; no secrets in outputs or ledger.
- Rollout: observe -> prefer through tool descriptions/context -> measure against raw edits -> enforce raw
  edit blocking for indexed code only after a measured win on failed-edit rate and tokens read per task;
  keep docs/config/unindexed escape, kill switch, and stop if edit quality drops.

## First slice (C1, built 2026-12-19)

- Schema v8: `syntax_errors` populated during incremental refresh; `codex_waivers`; `codex_claims` table
  reserved for coordination.
- `src/codex.rs`: executable codex rules with stable IDs and severities:
  - `validity.syntax` (invariant): syntax errors recorded per indexed file.
  - `reuse.duplicate-shape` (preference): same-shape copy groups across the store.
  - `proof.untested-callers` (preference): called parts with no test edge reaching them, with exact/by-name
    caller facts.
  - `structure.import-cycle` (policy): file import cycles per repo.
- CLI: `brickyard rules`, `brickyard audit [TARGET] [--severity S] [--json]`,
  `brickyard context <task|path>`, `brickyard waive ID --reason TEXT`.
- MCP: tools `rules`, `audit`, `context`, `waive`.
- Proactive output: `show` appends open findings for the file; `change` appends remaining open findings on
  touched files after applying.
- Tests cover syntax/duplicate/untested/cycle findings, waiver suppression, scope filter, context pack,
  change/show inline findings, MCP list/call.

## Next slices

| Slice | Builds | Check |
|---|---|---|
| C2 | Blueprint file (`blueprint.toml`/`codex.toml`) and structure/boundary/entry-point rules; rule versions and expiry waivers | fixture blueprint mismatch reports exact boundary finding; changing blueprint changes audit without reindex |
| C3 | Cross-tree guard, claims/leases, shared ledger; workspace/worktree roots | two worktrees writing the same new shape: second refused naming the first; claim prevents parallel duplicate capability |
| C4 | `rename`/`delete`/move semantic ops on change plane; proof cache; campaign plan/apply for mechanical rewrites | rewrite fixture across two trees updates callers/imports, tests pass per tree, conflict rolls back one tree only |
| C5 | Proof runner commands, `proven`/`unproven` labels, campaign status and regression prevention | behavior-changing fixture stays unproven without tests and blocks auto-apply by policy |
| C6 | Board integration and optional scheduled audit notifications after measurement | new high-impact finding files one board item; no duplicates |

## Anti-goals

- No rule prose treated as enforcement; if it matters it has a check.
- No model in the hot path or deciding sameness.
- No arbitrary score replacing facts; no fixed ranking caps.
- No silent waiver or silent enforcement of preference rules.
- No blind behavior-changing bulk rewrite.
- No per-agent standards or hidden memory in prompts; the store/ledger is the memory.
