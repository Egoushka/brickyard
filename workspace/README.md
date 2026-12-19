# Brickyard content seed

Authored content lives here, in git. SQLite is a rebuildable index; nothing in this directory is generated
from the index, and no index or database file is committed. Media and screenshots are content-addressed by
sha256 (see `media/README.md`).

This is the first slice of Pillar 4: one seed for two real consumers, in `personal/brickyard` until a
public/private boundary is proven.

## Layout

| Path | What it is |
|---|---|
| `taste/taste.toml` | Structured taste ledger v1 (`brickyard.taste.v1`), seeded from `skills/ui-design/references/taste.md`. |
| `taste/SCHEMA.md` | The v1 field contract, validation rules, and query/render commands. |
| `media/README.md` | Content-addressed media layout and the private/public fence. |

The original `skills/ui-design/references/taste.md` stays unchanged for `ui-gate` and other current readers.
It is the source snapshot for this seed; new verdicts go into both until the readers move to the structured
ledger.

## Consumers

1. `brickyard taste find/show/render` queries and renders the seed directly; no code index or SQLite file is
   needed.
2. The planned Wheelhouse Taste/Atelier panel and the `ui-design` workflow read the same ledger through
   brickyard instead of copying verdicts into another list.

Split this into a separate content repository only when a proven public/private boundary requires it; until
then this seed stays beside the code that reads it.

## Editing rules

- Append entries; never delete or silently rewrite a verdict. A reversal is a new entry with its own date.
- Keep the verdict text in Yehor's exact words and keep `source` pointing at the original line.
- Add a `media` row with the sha256 when evidence exists; commit the bytes only when cleared for this repo.
- Run `brickyard taste render` to check the human-readable view and `cargo test` to validate the seed.
