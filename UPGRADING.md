# Upgrading brickyard

Each [GitHub release](https://github.com/Egoushka/brickyard/releases) lists what changed. Anything that needs action from you (a renamed option, a changed default, a removed command) is under an **Upgrading** heading in that release's notes. The notes are generated from commit titles: a title with `!` after the type (`feat!:`) or a `BREAKING CHANGE:` footer is a breaking change and always gets that heading.

Versions follow [semantic versioning](https://semver.org): a patch (`x.y.Z`) is a fix, a minor (`x.Y.0`) adds something and keeps working, a major (`X.0.0`) may need changes on your side.

## 1.0.0 to the next release

- `find` lines now end with `| facts` (tested by, used in, copies and repos, last change), and ties in text rank order tested and used parts first. A script that parses a line should cut at ` | `.
- `dups` takes an optional target and `--repo`, `--lang`, `--across` and `--group`; output stays one page of group blocks.
- New: `same`, `feature` (CLI and MCP tools), and entry tables in the index; existing files are parsed again on the next refresh because the parser version moved to 2. Nothing to run.
- `brickyard mcp` now offers 59 tools in a build from source.
- Test results, coverage, waivers, bugs, campaigns and the ledger move out of the index into a facts database on the first
  open. Nothing to run. With a `repos.toml` it is `.brickyard/facts.db` beside that file: include the folder in your
  backup. A binary older than this one still writes the old tables; the next newer one moves those rows, and the older
  one does not see rows already moved.

## 0.5.x to 1.0.0

- Every MCP tool input schema now sets `additionalProperties: false`, and tools with no arguments take a strict empty object schema. Clients that sent unknown or misspelled fields to brickyard tools now get a validation error instead of the field being silently ignored. Update MCP calls to send only documented arguments.
- `claims` no longer deletes expired rows as a side effect and is annotated read-only.
- `proof`, `notify` and the campaign/rename/delete/move tools declare truthful destructive/idempotent hints; clients that gate on `destructiveHint` will prompt for `proof` and `notify` too.
- Workspace wiring classifies all 35 brickyard MCP tools: 18 read and 17 write, with every write tool denied in the deep child preset.

To check what you have: `brickyard --version`. If something stops working after an upgrade, run the diagnostics and [open a bug](https://github.com/Egoushka/brickyard/issues/new?template=bug.yml).
