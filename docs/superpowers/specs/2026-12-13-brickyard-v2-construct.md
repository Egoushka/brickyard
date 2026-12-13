# Brickyard v2: build systems from parts that already exist

Status: design, 2026-12-13. Extends `2026-12-08-brickyard-design.md` (v0: parse, index, find, show, dups, MCP).
Owner's words (2026-12-13): "goal of brickyard is to construct systems based on code ... if agent writing smth he
might not even need to write smth new - he can just take smth from there and it's already tested ... functions came
to classes, classes to features, features to modules ... create new products in seconds because we already have it
all - we just need to connect it all".

## Intent

Today brickyard answers "where is the function that does X?". v2 answers three more questions:

1. **What is this made of?** A part belongs to a unit, a unit to a feature, a feature to a module, a module to a
   product. The store knows the levels and the links between them.
2. **Can I trust it?** Each part carries facts, not opinions: which tests reach it, how many places use it, when it
   last changed, which copies of it exist.
3. **Can I take it instead of writing it?** An agent asks for a capability and receives the part with everything it
   needs to work (its dependencies, its tests), placed into the target repo with a record of where it came from.

The measure of success is one number: **the share of new code that was taken, not written**, with cost per landed
task next to it.

## The honest limits (and the design that answers each)

| Limit | Why it is real | Answer in this design |
|---|---|---|
| A part does not move between languages | The estate is C#, TypeScript, Python and Rust; a C# method cannot be placed in a Rust crate | Taking works inside one language. Across languages brickyard returns the part as a *reference to port*, with its tests as the contract the port must pass |
| Two copies that look alike may behave differently | Models judge "same behaviour" barely above chance (v0 spec, anti-goals) | Sameness is decided by shape hash first, then by running both copies on the same inputs (behaviour fingerprint). A model never decides it |
| Parts carry their surroundings | A function assumes its repo's error type, config, logging, async runtime | A part is taken with its dependency closure. When the closure is large, the answer is "this is a feature, take the feature or depend on its package" |
| "Products in seconds" | True only for a product of a family that already exists | Blueprints (level 5) cover the families the estate already has several of: MCP server, small .NET service, Rust CLI. A new family is built once by hand, then becomes a blueprint |
| A shared part with one user is a guess | The owner's standing rule: abstract from two consumers | Promotion to a shared package needs two real consumers found by the store, never a prediction |
| A giant catalogue nobody calls | v0 pre-mortem, point 1 | Brickyard is in the path, not beside it: the guard runs at edit and landing time, and `take` is cheaper for the agent than writing |

## The five levels

| Level | What it is | How brickyard knows it | No model needed? |
|---|---|---|---|
| 1. Part | function, method, type | tree-sitter (v0) | yes |
| 2. Unit | class, file or module that groups parts | containment in the syntax tree and the file path | yes |
| 3. Feature | everything one entry point reaches: an HTTP route, a CLI command, an MCP tool, a hook, a scheduled job, plus the tests and config it touches | entry points found by per-language patterns; reach found by following calls and imports | yes; a model may draft the one-line description, which a person or a test confirms |
| 4. Module | a package that can be depended on: a crate, a NuGet package, an npm package, a Python package | manifest files (`Cargo.toml`, `*.csproj`, `package.json`, `pyproject.toml`) | yes |
| 5. Product and blueprint | a repo that ships; a blueprint is the recipe of a product family: which modules and features, wired how | `repos.toml` plus a `blueprint.toml` written when the second product of a family appears | the recipe is written once by hand |

## The store grows three things

1. **One store for every repo.** v0 keeps one database per root. v2 adds a workspace store that lists roots
   (from a manifest such as `repos.toml` or a plain list) so one `find` searches all of them and names the repo.
2. **Edges.** `calls`, `imports`, `tests` (a test part that reaches a part), `contains` (level to level),
   `copy_of` (same shape or same behaviour), `taken_from` (provenance of a taken part). Edges come from the syntax
   tree by name resolution inside a file and its imports. That is approximate; where a language has a precise
   indexer the edge source can be swapped without changing the store.
3. **Facts per part**, each computed, each with its source: `tested_by` count, `used_by` count, `repos` it appears
   in, `last_changed`, `copies`. `find` ranks by text match first and by these facts second, and prints them in the
   one-line answer: `split_words  src/query.rs:120  tested by 3, used in 4 places, no copies`.

## The verbs

| Verb | Does | Level |
|---|---|---|
| `find`, `show`, `dups`, `stats` | as v0, across all repos, with facts | 1 |
| `map REPO|PATH` | prints the levels of a repo: modules, features, units, with sizes | 2 to 4 |
| `feature NAME` | one feature: entry point, the parts it reaches, its tests, its config | 3 |
| `same WORDS` | every implementation of one capability across repos, grouped by shape, with facts; the list a consolidation starts from | 1 to 3 |
| `take PART|FEATURE --into REPO` | same language: adds the dependency when the part lives in a published module, otherwise places the part with its closure and tests and writes a `taken_from` record. Other language: prints the part, its tests and its closure as a porting brief | 1 to 3 |
| `guard` | at edit time, pre-commit and landing: a new part whose shape matches an existing one is refused, and the answer names the original and the `take` command. A recorded miss ("I looked, this is different because...") passes | 1 |
| `promote GROUP` | a copy group with two or more consumers becomes one part in a shared module; every consumer is rewritten to use it; the copies are deleted; admitted only when the behaviour fingerprint matches and every consumer's tests pass | 1 to 4 |
| `new PRODUCT --from BLUEPRINT` | creates a product of a known family from its recipe | 5 |
| `replace`, `rename`, `add` | part-level writes that update the store in the same call | 1 |

All verbs are also MCP tools. Output stays token-cheap (v0 check A4 applies to every new verb).

## How this makes AI code cheaper, better, easier to keep

| Cost today | What changes | Measured by |
|---|---|---|
| Reading files to learn what exists | one-line answers with facts | bytes read per task, before and after |
| Writing what already exists | `guard` refuses it, `take` supplies it | share of new parts taken; copy groups over time |
| Testing what was already proven | a taken part brings its tests; a part's content hash is the key a proof can be looked up by | checks run per landing |
| Fixing the same bug in five copies | `promote` leaves one copy | copy groups with two or more consumers |
| A rewrite that starts from zero | `same` and `map` give the list of what to merge and what it is made of | used first on the chargehand consolidation (below) |

## First job: the chargehand consolidation

The rebuild (`workspace: context/ai-setup/audits/2026-12-13-rebuild.md`) needs one queue, one admission gate, one
price table and one router where there are two to four each, spread over C#, TypeScript and Python. That is exactly
`same` and `map`. Phases B1 to B3 below are ordered so they deliver those two verbs first; the consolidation is the
test that they are useful.

## Phases (each ends on a machine-run check that can fail)

| Phase | Builds | Check |
|---|---|---|
| **B1 Everywhere** | workspace store over many roots; installed on the devbox; MCP server registered in the agent setup; call counting | `brickyard find` from the workspace root returns a known part from each of three different repos, each line naming its repo; the wired check passes |
| **B2 Levels and edges** | `contains`, `calls`, `imports`, `tests` edges; modules from manifests; `map` | on a fixture repo with a known structure, `map` prints exactly the planted modules, units and call edges; a planted test is linked to the part it calls |
| **B3 Facts and `same`** | facts per part, ranking by facts, `same`, `feature` with entry-point patterns | on the fixture, a part with a test and three callers outranks an untested copy with the same words; `same` groups two planted renamed copies from two roots |
| **B4 Guard** | edit-time, pre-commit and landing guard with miss receipts | a planted duplicate commit is refused and names the original; the same commit with a receipt passes (v0 phase P2 check) |
| **B5 Take** | `take` with closure, tests and provenance; porting brief across languages | taking a planted part into a second fixture repo makes that repo's build and the brought tests pass; `taken_from` is recorded |
| **B6 Behaviour and promote** | behaviour fingerprint in a sandbox; `promote` | two planted same-behaviour different-shape parts are grouped; a different-behaviour pair is not; a promotion leaves one copy and green tests in both consumers |
| **B7 Writes** | `replace`, `rename`, `add` | after each write the store answers correctly without a refresh; a rename updates every caller the edges know |
| **B8 Blueprints** | `blueprint.toml`, `new` | a product created from the first blueprint builds, passes its tests and answers its health check |

B1 to B3 need no model and no change to how agents write. B4 is the first point where brickyard is in the path.

## What stays true from v0

No model in the hot path. No fixed caps or thresholds. No always-on service. One binary. Rules are tools that exit
non-zero. Parts never come from model memory, only from the store.

## Pre-mortem additions

1. **Edges are wrong often enough to mislead.** Name resolution without a type checker confuses overloads and
   same-named methods. Answer: every edge carries how it was found (`exact`, `by-name`); facts built on `by-name`
   edges print as "about"; the B2 fixture measures precision and the ratchet keeps it from falling.
2. **Promotion creates a shared module nobody wants to own.** Answer: a promoted part lands in an existing kit per
   language (`switchknife` for .NET; one crate and one npm package to be named when their first promotion happens),
   never in a new repo per part.
3. **`take` copies rot.** Answer: `taken_from` records the source hash; `dups` reports a taken copy whose source has
   moved, so it is re-taken or promoted.
