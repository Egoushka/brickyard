# Brickyard change requests: writes go through the code database

Status: design, 2026-12-19. Extends `2026-12-13-brickyard-v2-construct.md` (B7 writes) and the owner's
direction (2026-12-19): "brickyard the thing, from where code is changed in my setup. so agents won't do it by
hands, but rather create some kinds of requests, that immediately handling and return agent result with things,
that will allow to write better code".

## Intent

An agent changes code by sending a request to brickyard, not by editing a file. Brickyard handles the request
in the same call and returns the facts the next attempt needs: what refused it (syntax position and expected
token, an existing part with the same shape), what it changed (parts added, changed, removed, their lines and
signatures), what depends on it (callers, tests, each exact or by-name) and the refreshed index. A refused
request writes nothing.

## Requests

One request is one JSON object (`brickyard change [--dry-run] [FILE|-]` reads it from a file or stdin; MCP
exposes the same three ops as `edit`, `add`, `replace`):

| op | fields | does |
|---|---|---|
| `edit` | `path`, `old`, `new`, optional `replace_all` | Replaces exact text in a file. `old` must match once unless `replace_all`. |
| `add` | `path`, `source`, optional `after` | Creates a file, or inserts `source` after the part `after` (default: end of an existing file). |
| `replace` | `at`, `source` | Replaces one whole part, addressed as `show` does (`[repo:]path:line` or `(qualified) name`). |

Common optional fields: `repo` (needed to pick a root in a workspace store when `path` does not name one file),
`receipt` (why a new part with an existing shape is different; recorded as a miss so the same candidate passes
later), `dry_run` (validate and report, write nothing).

## The immediate result

Every response is lines of text:

- **Refused**: `refused <op> <place>: <reason> — nothing written`, then one line per cause.
  - Syntax: `path:line:col: expected '}'` or `unexpected '<text>'` for each error/missing node tree-sitter finds
    in the new content of a supported language.
  - Shape duplicate: the new or changed part whose shape hash equals an existing part, with the existing part's
    place, lines, kind, name and signature; reuse line (`brickyard show ...`) and the receipt option.
  - Text/address problems: old text absent or repeated, ambiguous or unknown part, path escaping its root.
- **Applied** (`applied <op> <place> (lines A→B)`, or `would apply` for a dry run):
  - one line per `+` added, `~` changed, `-` removed part, with lines, kind, qname and signature;
  - `callers (N): ...` and `tests (N): ...` edges to the changed parts with `[exact]`/`[by-name]`, from the
    refreshed store; lists longer than ceil(sqrt(parts)) print the count and point at `map`;
  - `index: walked ... reparsed ... parts ...` from the refresh the request performed.
  - Receipt lines when a miss receipt let a duplicate pass.

## First slice (C1, built 2026-12-19)

- `parse::errors`: tree-sitter error and missing nodes with 1-based line and column.
- `change` module: `edit`, `add`, `replace`, atomic refusal before any write, duplicate-shape guard with
  persisted receipts (`change_misses`, schema v7), part diff, caller/test impact, dry run.
- CLI `brickyard change` and MCP tools `edit`, `add`, `replace`.
- Tests: a planted repo checks syntax refusal leaves the file unchanged and reports line:col; valid edit updates
  the store immediately and returns changed part, caller and test; `add` refuses a renamed clone, passes with a
  receipt, and passes the same candidate again without a receipt; `replace` by path:line and qname; dry run writes
  nothing; MCP round trip lists and calls the new tools.

## Open next

- `rename` (rewrite callers along exact edges) and `delete` (refuse or report callers left dangling).
- Enforce the path in the agent setup: deny raw file edits on indexed repos and point at these tools; measure
  tokens and failed edits against raw Edit (v2 B4/B7).
