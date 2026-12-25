---
title: "Quickstart"
description: "Build brickyard from source, index a repository, and run find, show and dups once."
order: 2
section: "Get started"
---

## Requirements

- A Rust toolchain that supports edition 2024 and the WebAssembly runtime (Rust 1.95 or newer). CI uses the `stable` toolchain. See [Cargo.toml](../../Cargo.toml).
- A C compiler. The tree-sitter grammars and the bundled SQLite are compiled from C during the build.
- `git`, to clone the repository.

No release binary exists yet, so you build from a clone.

## Install

```bash
git clone https://github.com/Egoushka/brickyard.git
cd brickyard
cargo install --path .
```

The first build compiles several grammars and SQLite and can take several minutes. When it ends, check the binary:

```bash
brickyard --version
```

It prints `brickyard 0.1.0`.

## First run

Go to the repository you want to index, or pass it with `--root`. The first command builds the index:

```bash
cd /path/to/your/repo
brickyard index
```

The output is one line of counts, for example:

```text
walked 14 reparsed 14 removed 0 parts 108 in 98.8 ms
```

Then ask a question in plain words:

```bash
brickyard find "split a string into words"
```

Each result is one line: the file and line range, the kind, the qualified name, then the signature.

```text
src/parse.rs:317-344 fn split_words  pub fn split_words(s: &str) -> Vec<String>
```

Print the source of a part by `path:line` or by name:

```bash
brickyard show src/parse.rs:317
brickyard show split_words
```

List parts that have the same shape:

```bash
brickyard dups
```

## How you know it worked

- `brickyard index` printed a line starting with `walked`, and its `parts` number is above zero.
- `brickyard stats` lists your languages, for example `files 14 parts 108 (rust 91, typescript 5, ...) db 104 KiB`.
- `brickyard find` printed lines in the form `path:start-end kind name  signature`, or `no match` if nothing fits the words.

If a command prints an error instead, see [Troubleshooting](troubleshooting.md).

## Next steps

- Use brickyard from an agent: [MCP server](mcp.md).
- See every option: [Reference](reference.md).
