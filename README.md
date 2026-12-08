# brickyard

Code kept as a database of parts. Brickyard parses a repo with tree-sitter (Rust, Python, TypeScript, JavaScript, Go, C#), stores every definition in SQLite with content and shape hashes, and answers "is there already a part that does X?" in one line per part. Re-indexing after an edit reparses only the changed files.

```
cargo install --path .
brickyard find "parse config file"        # path:lines kind name  signature
brickyard show src/config.rs:42           # that part's source
brickyard dups                            # same-shape parts (renamed-variable clones)
brickyard mcp                             # MCP server on stdio: find, show, dups, refresh
```

`--root DIR` picks the repo (default: current directory). The index lives in `$XDG_STATE_HOME/brickyard/`.

MCP config: `{"command": "brickyard", "args": ["mcp", "--root", "/path/to/repo"]}`.

Docs: <https://hrabovskyi.online/projects/brickyard/docs/>

Design: [docs/superpowers/specs/2026-12-08-brickyard-design.md](docs/superpowers/specs/2026-12-08-brickyard-design.md). Licence: MIT.
