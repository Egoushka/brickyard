# Taste ledger schema v1

Format: TOML, schema id `brickyard.taste.v1`. `taste.toml` beside this file is an example. The Rust loader
and query API are in `src/taste.rs`; the CLI is `brickyard taste find|show|render`.

## Top level

| Field | Type | Meaning |
|---|---|---|
| `schema` | string | Must be `brickyard.taste.v1`. |
| `title` | string | Human title rendered as the markdown H1. |
| `source` | string, optional | Where this seed was extracted from. |
| `preface` | string, optional | Preamble rendered under the H1. |
| `entry` | array of tables | The verdicts and rules, in source order (newest first within each section). |

## Entry

| Field | Type | Meaning |
|---|---|---|
| `id` | string, required, unique | Stable slug: `<kind>-<date>-<surface>-<slug>` for dated entries, `rule-<slug>` for derived rules. |
| `kind` | `like` \| `dislike` \| `rule` | The ledger section: Likes, Dislikes, or Standing rules derived from the above. |
| `precedence` | `owner-verdict` \| `standing-rule` | `owner-verdict` is a direct dated record of the owner's words or ruling; `standing-rule` is an undated rule distilled from verdicts. Direct words outrank a derived rule when they conflict. |
| `date` | `YYYY-MM-DD`, optional | The verdict date. Absent only for the undated derived standing rules. |
| `scope` | `global` \| `project` | `global` applies across projects; `project` applies to the named project/surface/object. |
| `project` | string, optional | Normalized project slug (`notes-app`, `shop`). |
| `surface` | string, optional | Board, screen, component or feature the verdict is about. |
| `object` | string, optional | Commit, PR/issue number, path, prototype directory, or screen reference when the entry names one. |
| `media` | array of tables, optional | Evidence hashes (screenshots/media) tied to the entry. |
| `quotes` | array of strings, optional | Exact quoted fragments from the owner in `verdict`; empty/omitted when the entry has no double-quoted words. |
| `check` | table, optional | Optional check result when a gate/check was run for this object: `result` (`pass` \| `fail` \| `n/a`), optional `note`, optional `source`. |
| `verdict` | string, required | The original entry text verbatim, without the leading markdown `- `. This preserves every word, including nested faults. |
| `source` | string, required | Where the entry came from, such as `notes/taste.md:<line>` or `<start>-<end>` for a multi-line entry. |

### Media table

| Field | Type | Meaning |
|---|---|---|
| `sha256` | string, required | 64 lowercase hex characters: content hash of the screen/media bytes. |
| `kind` | string, required | e.g. `screenshot`. |
| `label` | string, optional | What the shot shows (`overview`, `goal focus`, ...). |
| `source_path` | string, optional | Where the bytes were when the verdict was recorded, if not yet copied next to the ledger. |

## Example

[taste.toml](taste.toml) holds one entry of each kind, with media and a check.

## Validation

`brickyard::taste::Ledger::validate` (run by `load` and the CLI) checks:

- `schema == "brickyard.taste.v1"`, non-empty title, non-empty entry ids, verdicts and sources;
- unique ids;
- dates are `YYYY-MM-DD`;
- `project` scope has at least one of `project`, `surface` or `object`;
- every media `sha256` is 64 lowercase hex characters;
- `check.result`, when present, is `pass`, `fail` or `n/a`.

## Query and render

```sh
brickyard taste find "muted text"
brickyard taste find --kind rule --scope global
brickyard taste find --project shop --json
brickyard taste show rule-chip-height
brickyard taste render
```

`taste` resolves the ledger from `--ledger PATH`, `$BRICKYARD_TASTE_LEDGER`, or `workspace/taste/taste.toml`
in the current directory or an ancestor. `taste render` prints the human-readable markdown with sections
Likes, Dislikes and Standing rules; it never writes to any file.
