---
title: "Quickstart"
description: "Install brickyard, index a repository, and run find, show and dups once."
order: 2
section: "Get started"
---

## Install a release

```bash
f=$(mktemp) && curl -fsSL https://github.com/Egoushka/brickyard/releases/latest/download/install.sh -o "$f" && sh "$f"
```

The script checks the sha256 of the build for your OS and CPU and puts `brickyard` in `~/.local/bin`; `INSTALL_DIR`
changes the folder and `VERSION` picks a release. It needs `curl` or `wget`, and `sha256sum` or `shasum`.

| Platform | Release build |
|---|---|
| Linux x86_64, glibc | yes |
| Linux arm64, glibc | yes |
| macOS, Apple silicon | yes |
| macOS, Intel | no: build from source |
| Windows | no |

From the next release, Linux builds are made on Ubuntu 22.04, so they run on Debian 12, Ubuntu 22.04 and newer.
Release 1.0.0 was built on Ubuntu 24.04: on Debian 12 it works but prints a `GLIBC_2.39` warning on every command.

## Or build from source

A source build has what `main` has, which can be more than the latest release. You need:

- A Rust toolchain that supports edition 2024 and the WebAssembly runtime (Rust 1.95 or newer). CI uses the `stable` toolchain. See [Cargo.toml](../../Cargo.toml).
- A C compiler. The tree-sitter grammars and the bundled SQLite are compiled from C during the build.
- `git`, to clone the repository.

```bash
git clone https://github.com/Egoushka/brickyard.git
cd brickyard
cargo install --locked --path .
```

The first build compiles several grammars and SQLite and can take several minutes.

Either way, check the binary:

```bash
brickyard --version
```

It prints the version and, for a build that knows it, the commit: `brickyard 1.0.0 (123456789abc)`.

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

## What it writes, and what leaves your machine

brickyard keeps everything it builds outside your repositories:

- `$XDG_STATE_HOME/brickyard/` (default `~/.local/state/brickyard/`): the indexes, fetched grammars and the `references` store with its clones.
- `$XDG_CONFIG_HOME/brickyard/` (default `~/.config/brickyard/`): only a `languages.toml` you write yourself.
- With a `repos.toml`, one folder beside it, `.brickyard/`, for claims, waivers, bugs and other records that outlive an index.

The commands that change code (`brickyard mcp` offers them to an agent) write to the files you name.

Your code is not sent anywhere. The network is used only when you ask for something that is elsewhere: `references add` and `references update` download other people's repositories, and `languages fetch` downloads a grammar. `notify`, `proof` and campaigns run commands that you or your repository define, and those can do anything a command can.

## Remove it

```bash
rm ~/.local/bin/brickyard                      # or the folder you gave INSTALL_DIR
rm -r ~/.local/state/brickyard ~/.config/brickyard
```

Then delete `.brickyard/` beside your `repos.toml`, if you have one, and the `brickyard` entry in your MCP client.

## Next steps

- Use brickyard from an agent: [MCP server](mcp.md).
- See every option: [Reference](reference.md).
