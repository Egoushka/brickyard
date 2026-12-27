<picture>
  <source media="(max-width: 600px)" srcset=".github/readme/welcome-phone.svg">
  <img alt="A five-panel graphic novel. At night an agent starts to write a check for the last digit. Wait: ask the brickyard first. A torch finds the one brick in the wall that already does it, CheckLuhnDigit, used by 7 country validators. Same function, new name." src=".github/readme/welcome.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/Egoushka/brickyard/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Egoushka/brickyard/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/Egoushka/brickyard/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Egoushka/brickyard?label=release"></a>
  <a href="LICENSE"><img alt="Licence: MIT" src="https://img.shields.io/badge/licence-MIT-5f5a51"></a>
</p>

Ask your repository whether a part that does X already exists, and get one line per match: file, lines, kind, signature.

It is a command line tool and an MCP server for coding agents. It splits the code into parts (functions, methods, types) with tree-sitter, keeps them in SQLite and answers a question in plain words. It reads Rust, Python, TypeScript, JavaScript, Go and C#; more languages come [by configuration](docs/guide/languages.md).

**Status:** usable. Latest release 1.0.0, for Linux with glibc (x86_64, arm64) and macOS on Apple silicon.

## Quickstart

Install. The script checks the sha256 of the build and puts `brickyard` in `~/.local/bin` (`INSTALL_DIR` changes it):

```sh
curl -fsSL https://github.com/Egoushka/brickyard/releases/latest/download/install.sh | sh
```

Then ask the question from the picture, in the repository it comes from:

```sh
git clone https://github.com/Egoushka/attest && cd attest
brickyard index
brickyard find "last digit check digit"
```

The first line of the answer:

```text
Attest/IdExtensions.cs:176-185 method IdExtensions.CheckLuhnDigit  public static bool CheckLuhnDigit(this string stringDigits)
```

In your own repository, run the same two commands with your own question. `brickyard dups` lists functions that already exist twice, also when their variables have other names.

If a command fails, `brickyard doctor` prints a report without secrets to paste into an issue. It sends nothing.

<details>
<summary>Build from source</summary>

You need Rust 1.95 or newer, a C compiler and git. The first build takes a few minutes.

```sh
git clone https://github.com/Egoushka/brickyard && cd brickyard
cargo install --locked --path .
```

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/demo-dark.svg">
  <img alt="Terminal recording: brickyard on its own source: index, find, show, dups" src=".github/readme/demo-light.svg">
</picture>

## Use it from your coding agent

`brickyard mcp` is an MCP server on stdio with 56 tools. Add it to your MCP client (Claude Code, Cursor and others) and name the repository it should answer about:

```text
{"command": "brickyard", "args": ["mcp", "--root", "/path/to/repo"]}
```

Give `--root` more than once, or a manifest with `--manifest repos.toml`, to search several repositories at once. The [MCP guide](docs/guide/mcp.md) lists the tools and shows how to load fewer.

## What it does

| You want to | Run |
|---|---|
| find a part by what it does | `brickyard find "parse config file"` |
| read parts, line ranges or a file outline | `brickyard show parse_config src/main.rs:10-40` |
| search text, config and docs too | `brickyard text "connection refused" RETRY_LIMIT` |
| see who uses a name | `brickyard callers parse_config` |
| see modules and how they depend on each other | `brickyard map REPO` |
| list copies, renamed ones included | `brickyard dups` |
| check whether a file you changed repeats something | `brickyard twins src/a.rs` |
| check a whole change before it lands | `brickyard check --dir . --base origin/main --at ship` |
| turn on one more language | `brickyard languages fetch kotlin` |
| tie a bug to parts, callers and failing tests | `brickyard bug add`, `brickyard correlate` |
| query a file of design verdicts | `brickyard taste find "muted text"` |

Not in the latest release yet: `text`, `callers`, `show NAME NAME` (several targets at once), `twins`, `check`, `references`, `languages`, `bug add`, `correlate`, `group`, `taste find`, `taste show` and `taste render`. A build from source has them.

- **Better questions.** Say what the part should do and add words its code probably uses: `brickyard find "refresh git remote state fetch sync poll"`.
- **Facts and guesses are marked.** Callers and map edges end in `[exact]` or `[by-name]`; `twins` says `is a copy of` for a fact and `may do the job of` for a suggestion.
- **It stays current.** Each answer checks the files it names against the disk, and only changed files are parsed again. The index lives in `$XDG_STATE_HOME/brickyard/`, outside your working tree.
- **What cannot be rebuilt is kept apart.** Test results, waivers and bugs sit in a [second database](docs/guide/reference.md#index) that no index rebuild touches.
- **Its recall is measured.** `brickyard eval` scores `find` on labelled questions, and CI fails below the baseline.

Every command and its options are in the [reference](docs/guide/reference.md).

## Code you did not write

`brickyard references` keeps public repositories in a separate store, for when you want to see how others did something. It reads the code and never builds or runs it.

```sh
brickyard references add https://github.com/BurntSushi/memchr --topic "substring search"
brickyard references find "find the first occurrence of a byte in a slice"
```

Every hit ends in `[repo@commit licence]`, with a note when the licence is copyleft or not recognised. Read such code for ideas; do not copy it.

## What it does not do

- It searches words, not meaning: no embeddings. It reads the words inside a function and matches other forms of them,
  but a question phrased in words the code does not use can still miss.
- It does not run code, so it cannot tell that two differently shaped functions behave the same.
- It has no server process, web page or UI: the command line and the MCP server are the whole interface.
- It splits only the languages above into parts. Any other text file is searched as text.

## Docs

The guide (quickstart, MCP, reference, how it works, troubleshooting) is in [docs/guide](docs/guide/index.md) and on
<https://hrabovskyi.online/projects/brickyard/docs/>. The design is in
[docs/superpowers/specs/2026-12-08-brickyard-design.md](docs/superpowers/specs/2026-12-08-brickyard-design.md).

## Help and feedback

- **Something broke or surprised you:** [open an issue](https://github.com/Egoushka/brickyard/issues/new/choose) with
  the output of `brickyard --version`, the command you ran and what it printed.
- **A security problem:** follow the security policy linked from the issue page, not a public issue.

## Licence

[MIT](LICENSE).
