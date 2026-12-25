# Brickyard: design

Date: 2026-12-08. Status: accepted for v0 (phases P0-P1 below). Source research: `~/Projects/docs/research/code-as-lego/` (report.md, notes/, verification.md).

## Intent

Code kept as a database of parts. An agent asks "is there already something that does X?" and gets the exact part (file, lines, signature) in a few hundred bytes instead of reading files. When a part changes, the database follows in the time it takes to re-read that one file, so the answer is never stale ("instant code redoing"). Later phases add the loop the research found nobody ships: describe a part, find a verified one, regenerate it, and refuse a new duplicate.

The research's central finding (report.md:7-8): the catalogue is not the product; the guard against new duplicates is. v0 builds the catalogue because the guard needs it, and measures it so later phases have a baseline.

## Goals

1. Index every definition (function, method, class, struct, trait, interface, type) in a repo into a local store, keyed by content hash and by shape hash (identifiers renamed away).
2. Re-index after an edit by touching only changed files; the cost of a one-file edit is close to a no-op walk.
3. Find a part from words that are not its name (agents describe intent, not identifiers).
4. Answers are token-cheap: one line per part, the body only on request.
5. Serve the same verbs over MCP (stdio) so any agent session uses them without a wrapper.
6. Report same-shape parts (Type-1/2 clones) as the seed of the guard.

## Non-goals (v0)

- Same-behaviour detection by running code (probe inputs, EQMiner-style). Phase P3.
- Embeddings / meaning search. `ws code` already does hybrid search with nytka-embeddings; Brickyard stays lexical + structural until the eval shows lexical is the bottleneck.
- Cross-language composition, WIT contracts, Wasm builds. Phase P4+.
- A server process, a UI, a web page. The CLI and MCP are the interface.

## Anti-goals

- No model in the hot path. Indexing and finding are deterministic; a model only drafts in P2 (describe) and never decides sameness (EquiBench: best model 63.8-76.2% vs 50% chance, verification.md:9).
- No prose rules as enforcement. Rules are tools that exit non-zero (context files: no success gain, >20% cost, arXiv 2602.11988).
- No fixed caps or thresholds. Result counts, duplicate cut-offs and pass bars derive from the run's own distribution or from the last merged measurement.
- No always-on service, no container, no browser, no Playwright.
- Parts never come from model memory; only from the index.

## Approaches considered

| Approach | Verdict | Why |
|---|---|---|
| Extend `ws code` (Python, SQLite FTS5 over chunks, D-284/D-366) | Rejected as the engine; kept as first consumer | Chunk-based, whole-workspace batch index, Python; no part identity, no shape hash, no MCP. Its 51-query eval (hit@5 30/51, 2026-12-03) becomes Brickyard's external recall check in P1. |
| reflex (Rust, trigram index, tree-sitter, MCP) / octocode (Rust, tree-sitter, GraphRAG, MCP) | Rejected as a base; read for ideas | Search tools: find text or meaning, no part identity, no shape hash, no guard or regenerate loop. Licences unknown in the knowledge DB (`ws know`). |
| `ws sym` (regex outline per call) | Rejected | No index; every call rescans. Good fallback, not a database. |
| Bit (components + MCP) | Rejected | JS/TS only, finds by name/text, no duplicate detection (report.md:17). |
| Unison-style content addressing | Adopted, partly | Content hash gives identity; hash match ≠ same behaviour (report.md:19), so it is identity only. |
| LSP / rust-analyzer / Roslyn per language | Rejected for v0 | Precise but one heavy server per language, needs builds and environments (env setup succeeds on 6.69% of Python repos, report.md:118). Tree-sitter parses without building. |
| ctags / universal-ctags | Rejected | Names and lines only; no body hashes, no incremental store. |
| Embedding vector store | Deferred (P2 gate) | Best embedding precision on commercial clones 39.71% (arXiv 2510.15480); adds a model and a store. Only if the lexical eval stalls. |
| **Tree-sitter + SQLite FTS5 + content/shape hashes, in Rust, MCP via rmcp** | **Chosen** | One static binary, no service, grammars compiled in, incremental by file stat + hash, deterministic. |

## Parts

### 1. Parse (`src/parse.rs`)
Tree-sitter grammars compiled in: Rust, Python, TypeScript/TSX, JavaScript, Go, C#. Each language lists its definition node kinds. A part carries: language, kind, qualified name (enclosing definitions joined by `.`), signature (text from the node start to its body, whitespace collapsed), doc (leading comments or Python docstring), line and byte span, `chash` = blake3 of leaf tokens without comments (formatting-insensitive identity), `shash` = blake3 of leaf kinds with identifiers and literals replaced (Type-2 clone key).

### 2. Index store (`src/store.rs`)
SQLite (rusqlite, bundled, WAL) at `$XDG_STATE_HOME/brickyard/<blake3(root)>.db`, outside the repo. Tables: `files(path, mtime_ns, size, hash)`, `parts(...)`, `parts_fts` (FTS5: name words with camelCase/snake_case split, signature, doc, path words). Refresh: walk with `ignore` (honours .gitignore), stat each supported file; unchanged mtime+size skips; changed stat with same blake3 updates the stat only; otherwise reparse (rayon, parallel) and replace that file's parts in one transaction. Deleted files drop their parts. Every query refreshes first unless told not to, so answers are never stale.

### 3. Query API (`src/query.rs`)
- `find WORDS [--kind K] [--lang L] [--limit N]`: FTS5 bm25 with column weights (names > signature > doc > path); query words split like names, stop words dropped, prefix-matched, OR-ed. Without `--limit`, candidates = ceil(sqrt(parts in index)), then the list is cut at its largest relative score drop (derived from this query's own scores). Output: `path:start-end kind qname  signature` per line.
- `show path:line | qname`: the part's current source.
- `dups`: groups of parts sharing `shash`, ordered by duplicated lines, cut at the largest drop unless `--all`.
- `stats`: files, parts, per-language counts, db size.
- `eval LABELS.toml [--baseline FILE]`: recall of `find` on a labelled set; exits 1 when below the baseline.

### 4. MCP server (`src/mcp.rs`, `brickyard mcp`)
rmcp stdio server, tools `find`, `show`, `dups`, `refresh`, with the same text output as the CLI. Tool descriptions say when to call them ("before writing a new function, call find"). One process per agent session; no daemon.

### 5. Regenerate loop (P2-P3, not v0)
`describe` drafts a part contract (intent, inputs/outputs, examples, effects; report.md:45) for the author to confirm; `regen` rewrites a part and admits it only if its examples and the repo's tests pass; `guard` (pre-commit, merge check and MCP) rejects a new function whose `shash` or behaviour fingerprint matches an existing part unless it carries a `find` receipt showing a miss (report.md:54).

## Acceptance checks (machine-run; each can fail)

| ID | Check | Command | Fails when |
|---|---|---|---|
| A1 | One-file re-index on a 10k-file repo | `cargo run --release --example reindex_bench` (CI prints all timings) | a one-file edit reparses ≠ 1 file, or its time > max(no-op re-index samples) + max re-index of the same file alone in a one-file store (parse, write, commit), both measured in the same run |
| A2 | Find recall on a labelled set | `brickyard eval eval/labels.toml --baseline eval/baseline.json` (CI) | recall@cut or recall@sqrt(N) below the last merged baseline (ratchet; first run records it) |
| A3 | MCP round trip | `cargo test --test mcp` | `initialize`, `tools/list` (4 tools) or `tools/call find` returns no expected part |
| A4 | Token-cheap output | `cargo test --test cli` | `find` output bytes ≥ the summed bytes of the hit parts' bodies (reading the answer must cost less than reading the code) |
| A5 | Clone seed | `cargo test --test cli` | a planted renamed-variable clone is not grouped with its original, or a different-shape function is |
| A6 | Incremental correctness | `cargo test --test cli` | after edit / delete / rename of a file, `find` returns a part that no longer exists or misses the new one |
| A7 (live) | Index this workspace's own repo on the devbox | `brickyard find "split camel case words" --root personal/brickyard` in the wired check | the known part `split_words` is not in the output |

## Pre-mortem (it is 2027-03 and Brickyard failed; why?)

1. **Nobody called it.** Agents kept using grep. → MCP descriptions say when to call; P1 adds it to the agent setup and measures calls via `ws usage` (mcp counts already reported there).
2. **Recall was too low to trust.** Lexical search misses intent phrasing. → A2 ratchet plus the `ws code` 51-query set in P1; embeddings only if both stall.
3. **It became a second `ws code`.** → `ws code` is a consumer, not a twin: P1 replaces its symbol chunking with Brickyard's parts or records why not.
4. **Heavy.** Many grammars, a service, a store per repo. → One binary, no service; store is one SQLite file per root in XDG state; grammars only for languages in `repos.toml`.
5. **Stale answers.** → refresh-before-query by default; A6.
6. **Noise from dups.** Getters and trivial bodies swamp the list. → ordered by duplicated lines and cut at the largest drop, no fixed minimum size.
7. **Built the catalogue, never the guard.** → P2 is the guard, and its check (a planted duplicate commit is rejected) is written now.

Owner values applied: Rust (whole engine); light (no service, one file store, no browser); own UI only if needed (none); no Playwright; no fixed caps (sqrt(N) candidates, largest-drop cut, ratchet baselines); token-cheap outputs (one line per part, A4).

## Phases

- **P0 (v0, this spec):** parse, index, find/show/dups/stats/eval, MCP. Checks A1-A7.
- **P1:** run on every personal repo (repos.toml roots); add `ws code` 51-query set as an external recall check; register the MCP server in the AI setup; measure calls.
- **P2:** `guard`: pre-commit + merge check + MCP refusal of a same-shape new function without a miss receipt. Check: a planted duplicate commit is rejected; a receipted miss passes (report.md:78).
- **P3:** behaviour fingerprint: run parts on shared probe inputs in a sandbox; confirm or reject `dups` candidates (report.md:46, 60).
- **P4:** `describe` + `regen`: contracts, examples, admission by tests (report.md:52, 79).

## Measured: one call against a chain of reads (2026-12-25)

Recorded lookups that agents made with search and ranged reads, asked again as one brickyard call each against a
copy of a workspace store, graded by hand. "Full": the answer holds everything the chain went to get.

| Set | Full | Partly | None | Characters returned | Characters, chain | Median time, first / repeat | Time, chain |
|---|---|---|---|---|---|---|---|
| 24 lookups | 7 | 13 | 4 | 97,597 | 275,398 | 0.33 / 0.26 s | 2.96 s |
| 20 further lookups | 2 | 14 | 4 | 183,593 | 180,823 | 0.31 / 0.25 s | 2.08 s |

What the 14 "partly" answers of the second set lack. "Completes" counts the lookups for which that fact is the only
one missing.

| Missing | In | Completes | Cost | Decision |
|---|---|---|---|---|
| Git history: log, tags, merge base, diff of two commits | 3 | 2 | new CLI and MCP surface around git; one also fetches, which lookups never do | not built |
| Source around a place the first answer named | 9 | 2 on paper, about 0 in use: one is a read the harness requires before an edit, the other needs a second call anyway | large output | not built |
| The right one of several same-named parts | 1 | 1 | about 20 lines | built |
| A further literal learned from the first answer | 6 | 0 | a second call whatever the tool does | none |
| Matches left out for room | 5 | 0 | `--all` prints them | none |
