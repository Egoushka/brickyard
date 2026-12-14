# Upgrading brickyard

Each [GitHub release](https://github.com/Egoushka/brickyard/releases) lists what changed. Anything that needs action from you (a renamed option, a changed default, a removed command) is under an **Upgrading** heading in that release's notes. The notes are generated from commit titles: a title with `!` after the type (`feat!:`) or a `BREAKING CHANGE:` footer is a breaking change and always gets that heading.

Versions follow [semantic versioning](https://semver.org): a patch (`x.y.Z`) is a fix, a minor (`x.Y.0`) adds something and keeps working, a major (`X.0.0`) may need changes on your side.

To check what you have: `brickyard --version`. If something stops working after an upgrade, run the diagnostics and [open a bug](https://github.com/Egoushka/brickyard/issues/new?template=bug.yml).

## 0.4.0

- The store schema is now 4. An older store is dropped and rebuilt on the first run; nothing to do.
- `dups` takes a target and `--repo`, `--lang`, `--across`, `--all`, `--group`. The default output is one line per group
  with a closing line for what was cut; before, it printed every group's members. Use `dups --group HASH` for the
  members. The MCP `dups` tool takes the same arguments.
- `find` lines end with `| facts` (tested by, used in, copies, last change), and ties in text rank now order by those
  facts. A script that parses a line should cut at ` | `.
- New: `same`, `feature` (CLI and MCP tools), Bash and Kotlin parts, the manifest `[workspace]` table, shebang languages.
- The MCP server reads roots again on every call.
