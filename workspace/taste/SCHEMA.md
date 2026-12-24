# Taste ledger schema v1

Format: TOML, schema id `brickyard.taste.v1`. The seed is `taste.toml` in this directory. The Rust loader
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
| `precedence` | `owner-verdict` \| `standing-rule` | `owner-verdict` is a direct dated record of Yehor's words or ruling; `standing-rule` is an undated rule distilled from verdicts. Direct words outrank a derived rule when they conflict. |
| `date` | `YYYY-MM-DD`, optional | The verdict date. Absent only for the undated derived standing rules. |
| `scope` | `global` \| `project` | `global` applies across projects; `project` applies to the named project/surface/object. |
| `project` | string, optional | Normalized project slug (`wheelhouse`, `tin`, `personal-website`, `gmail`). |
| `surface` | string, optional | Board, screen, component or feature the verdict is about. |
| `object` | string, optional | Commit, PR/issue number, path, prototype directory, or screen reference when the entry names one. |
| `media` | array of tables, optional | Evidence hashes (screenshots/media) tied to the entry. |
| `quotes` | array of strings, optional | Exact quoted fragments from Yehor in `verdict`; empty/omitted when the entry has no double-quoted words. |
| `check` | table, optional | Optional check result when a gate/check was run for this object: `result` (`pass` \| `fail` \| `n/a`), optional `note`, optional `source`. |
| `verdict` | string, required | The original entry text verbatim, without the leading markdown `- `. This preserves every word, including nested faults. |
| `source` | string, required | `skills/ui-design/references/taste.md:<line>` or `<start>-<end>` for a multi-line entry. |

### Media table

| Field | Type | Meaning |
|---|---|---|
| `sha256` | string, required | 64 lowercase hex characters: content hash of the screen/media bytes. |
| `kind` | string, required | e.g. `screenshot`. |
| `label` | string, optional | What the shot shows (`overview`, `goal focus`, ...). |
| `source_path` | string, optional | Where the bytes were when the verdict was recorded, if not yet copied into `workspace/media/`. |

## Example

```toml
schema = "brickyard.taste.v1"
title = "Yehor's taste ledger"
preface = "A cross-project record of his verdicts."
source = "skills/ui-design/references/taste.md"

[[entry]]
id = "rule-chip-height"
kind = "rule"
precedence = "standing-rule"
scope = "global"
verdict = '''Chips and badges get at least 4 px of vertical padding and a height of 24 px or more.'''
source = "skills/ui-design/references/taste.md:59"
```

With evidence and a check:

```toml
[[entry]]
id = "rule-2026-12-08-ledger-map-of-work"
kind = "rule"
precedence = "owner-verdict"
date = "2026-12-08"
scope = "project"
project = "wheelhouse"
surface = "Ledger Mac app (map-of-work)"
object = "wheelhouse mac/"
verdict = '''...'''
source = "skills/ui-design/references/taste.md:62"

[[entry.media]]
sha256 = "146004093f9315eedd1ded3398133355412a41bdbc1bcded5a58fb55d6f69fde"
kind = "screenshot"
label = "overview"
source_path = "scratch/ledger-design/shots/e1.png"

[entry.check]
result = "pass"
note = "optional check result"
```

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
brickyard taste find --project tin --json
brickyard taste show rule-chip-height
brickyard taste render
```

`taste` resolves the ledger from `--ledger PATH`, `$BRICKYARD_TASTE_LEDGER`, or `workspace/taste/taste.toml`
in the current directory or an ancestor. `taste render` prints the human-readable markdown with sections
Likes, Dislikes and Standing rules; it is the seed's markdown round-trip and never writes back to the original
`skills/ui-design/references/taste.md`.
