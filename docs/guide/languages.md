---
title: "Add a language"
description: "Turn on a shipped language or describe a new one in configuration."
order: 5
section: "Guides"
---

Rust, Python, TypeScript, JavaScript, Go and C# are compiled in. Every other language is an entry in a configuration
file. Files of a language that is not set up are still searched by `brickyard text`.

## Turn on a language that ships with an entry

```sh
brickyard languages list
brickyard languages fetch kotlin swift
```

`fetch` downloads the grammar, checks its SHA-256 and parses the entry's sample; a grammar that fails either is not
kept. `brickyard index` then reads the files; without it the next lookup starts that in the background. Grammars live in `~/.local/state/brickyard/grammars`. To turn a language off,
delete the file there named by the entry's hash.

## Add a language

Brickyard reads the first of these that exists:

1. the file named by `$BRICKYARD_LANGUAGES`
2. `brickyard-languages.toml` beside the manifest named by `--manifest` or `$BRICKYARD_MANIFEST`; a `repos.toml` that
   brickyard finds by itself does not count, because a cloned repo can hold one
3. `~/.config/brickyard/languages.toml`

```toml
[[language]]
name = "lua"
extensions = ["lua"]
comments = ["--"]
query = '''
(function_declaration name: (identifier) @name) @definition.function
(function_call name: (identifier) @name) @reference.call
'''

[language.grammar]
url = "https://cdn.jsdelivr.net/npm/@tree-sitter-grammars/tree-sitter-lua@0.4.1/tree-sitter-lua.wasm"
sha256 = "6d95607fc7d78964cfdf065ccb1ba76be5ed217c5ec0d0a3cace13c59fa1ae43"

[language.sample]
code = "function a() b() end"
parts = ["fn a"]
calls = ["b"]
```

- `extensions` and `files` (whole file names) say what the entry covers. An entry named like a compiled-in language may
  only add these: `name = "python"`, `extensions = ["pyx"]`.
- `query` is a tree-sitter query. `@definition.<kind>` with `@name` makes a part, `@reference.call` with `@name` a call,
  `@import` the text that names another file or module. Where the grammar puts a body beside its signature, `@body` in the
  same pattern joins them.
- `grammar` is a WebAssembly build (`tree-sitter build --wasm`) with its `sha256`, from an https `url` (a `.tgz` needs
  `member`) or a local `path`. Set `symbol` when the grammar's own name differs from `name`.
- `sample` must parse without errors and give exactly the listed parts, calls and imports.

`brickyard languages check` tries every entry, and `brickyard doctor` includes the same check. A change to an entry
reparses its files at the next command. A bad entry is left out and named on stderr and by both checks; the others stay.
When a grammar does not load, its files keep the parts they had, and every command tries again until it does.

## Limits

- Calls between files resolve by name. `rename` refuses added languages; `edit`, `replace`, `add`, `delete` and `move` work.
- A grammar is compiled when a process first parses a file with it, which costs more for a large grammar.
