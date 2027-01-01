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

**Status:** usable. Latest release 1.0.0, for Linux with glibc (x86_64, arm64) and macOS on Apple silicon. With glibc
older than 2.39 (Debian 12, for one) the 1.0.0 binary prints a `GLIBC_2.39` warning before each answer and still
answers.

## What a parts index lets an agent do

An agent that reads files learns about the code it happened to open. These answers come from the whole tree, with no
model call, in release 1.0.0:

- **Refuse the second copy before it exists.** A change sent through `brickyard change` (MCP tools `add`, `edit`,
  `replace`) that would write a function of an existing shape (its code with names and literals taken out) writes
  nothing and names the original, even when the function and its variables have new names.
  [The run below](#a-second-copy-turned-away) shows it.
- **Know what breaks before deleting.** `delete` refuses while something still calls the part, and lists the callers.
- **Ask several repositories at once.** Repeat `--root`, or point `--manifest` at a list of repositories, and each
  line of the answer starts with the repository it comes from.
- **Keep parallel agents off each other's work.** `claim` takes a piece of work, with a reason, until a lease runs
  out; a second agent gets an error naming the holder, and `ledger` shows what was changed, refused and claimed.
- **Run checks that need no reviewer.** `audit` reports duplicate shapes, called functions no test reaches, import
  cycles and layer rules broken (those you declare in `blueprint.toml`), each with a stable ID. `rules` lists what it
  checks.

## A second copy, turned away

[attest](https://github.com/Egoushka/attest), the repository in the picture, already checks Luhn digits. An agent wants
a card number check, has not looked, and writes its own: new class, new function name, new variable names. With
`brickyard` [installed](#quickstart) and `jq` to wrap the code in a change request:

```bash
git clone https://github.com/Egoushka/attest && cd attest
jq -Rs '{op: "add", path: "Attest/CardNumbers.cs", source: .}' <<'EOF' | brickyard change
namespace Attest
{
    public static class CardNumbers
    {
        public static bool IsLuhnValid(this string number)
        {
            int check = (int)Char.GetNumericValue(number[number.Length - 1]);
            number = number.Substring(0, number.Length - 1);
            var values = number.Select(c => (int)Char.GetNumericValue(c)).ToList();
            int[] doubled = { 0, 2, 4, 6, 8, 1, 3, 5, 7, 9 };
            var i = 0;
            var parity = values.Count % 2;
            return check == (values.Sum(d => i++ % 2 == parity ? d : doubled[d]) * 9) % 10;
        }
    }
}
EOF
```

It exits 1 and `Attest/CardNumbers.cs` is not created:

```text
refused add Attest/CardNumbers.cs: new part copies an existing part — nothing written
  new method CardNumbers.IsLuhnValid  Attest/CardNumbers.cs:5-14  copies Attest/IdExtensions.cs:176-185 method IdExtensions.CheckLuhnDigit  public static bool CheckLuhnDigit(this string stringDigits)
  reuse: brickyard show Attest/IdExtensions.cs:176
  or pass receipt: "why this is different" (recorded as a miss)
```

If the two really differ, the request carries `"receipt": "why"`; it is then written and the reason is recorded. Asking
to delete the original is refused too:

```bash
echo '{"op": "delete", "at": "Attest/IdExtensions.cs:176"}' | brickyard change
```

```text
refused delete Attest/IdExtensions.cs: 10 caller(s) still reference the part — nothing written
  Attest.Tests/IdExtensionsTests.cs IdExtensionsTests.CheckLuhnDigitVerifiesTheTrailingDigit [by-name]
  Attest/CountriesValidators/DominicanRepublicValidator.cs DominicanRepublicValidator.ValidateIndividualTaxCode [by-name]
  Attest/CountriesValidators/FranceValidator.cs FranceValidator.ValidateEntity [by-name]
  Attest/CountriesValidators/GreeceValidator.cs GreeceValidator.ValidateNationalIdentity [by-name]
  Attest/CountriesValidators/IndonesiaValidator.cs IndonesiaValidator.ValidateNpwp [by-name]
  Attest/CountriesValidators/IsraelValidator.cs IsraelValidator.ValidateEntity [by-name]
  Attest/CountriesValidators/SouthAfricaValidator.cs SouthAfricaValidator.ValidateNationalIdentity [by-name]
  Attest/CountriesValidators/SouthAfricaValidator.cs SouthAfricaValidator.ValidateVAT [by-name]
  Attest/CountriesValidators/SwedenValidator.cs SwedenValidator.ValidateEntity [by-name]
  Attest/CountriesValidators/SwedenValidator.cs SwedenValidator.ValidateIndividualTaxCode [by-name]
  pass a receipt to delete anyway: "why callers are safe"
```

`[by-name]` marks a caller matched by its name alone, so read it as likely, not proven.

## Quickstart

Install. The script checks the sha256 of the build and puts `brickyard` in `~/.local/bin` (`INSTALL_DIR` changes it):

```sh
curl -fsSL https://github.com/Egoushka/brickyard/releases/latest/download/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"   # this shell only; add it to your profile to keep it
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

You need Rust 1.95 or newer, a C compiler and git. The first build is long: `cargo` reported 4 min 22 s for it on four
CPUs of a busy shared machine.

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

`brickyard mcp` is an MCP server on stdio with 59 tools in a build from source (35 in release 1.0.0). Add it to your MCP client (Claude Code, Cursor and others) and name the repository it should answer about:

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
| see modules and how they depend on each other | `brickyard map` |
| list copies, renamed ones included | `brickyard dups`, narrowed with `--repo`, `--lang`, `--across` or a target |
| find every implementation of a capability across repos | `brickyard same price of a turn` |
| follow a feature from entry point to calls, tests and config | `brickyard feature` |
| check whether a file you changed repeats something | `brickyard twins src/a.rs` |
| check a whole change before it lands | `brickyard check --dir . --base origin/main --at ship` |
| turn on one more language | `brickyard languages fetch kotlin` |
| tie a bug to parts, callers and failing tests | `brickyard bug add`, `brickyard correlate` |
| query a file of design verdicts | `brickyard taste find "muted text"` |

Not in the latest release yet: `text`, `callers`, `show NAME NAME` (several targets at once), `twins`, `check`, `take`, `references`, `languages`, `same`, `feature`, `bug add`, `correlate`, `group`, `taste find`, `taste show` and `taste render`. A build from source has them.

- **Better questions.** Say what the part should do and add words its code probably uses: `brickyard find "refresh git remote state fetch sync poll"`.
- **Usage in the answer.** Each `find` line ends with facts: tested by, used in, copies and repos, last change. Ties in text rank order tested and used parts first, and facts counted from names alone say "about N".
- **Every implementation of a capability.** `brickyard same` matches any word of the query (stemmed, identifiers split), groups renamed copies with the repos they live in, then lists the rest by part or folder.
- **A feature end to end.** `brickyard feature NAME` starts at an HTTP route, CLI command, MCP tool, hook or scheduled job and follows calls to the parts it reaches, its tests and the config files it touches.
- **Scoped duplicates and workspace indexing.** `dups` takes a repo, path or language scope and `--across` keeps copies that span repos. A `[workspace]` root indexes the manifest directory once, skipping every repo folder, and extensionless scripts get a language from their `#!` line.
- **Facts and guesses are marked.** Callers and map edges end in `[exact]` or `[by-name]`; `twins` says `is a copy of` for a fact and `may do the job of` for a suggestion.
- **It stays current.** Each answer checks the files it names against the disk, and only changed files are parsed again. The index lives in `$XDG_STATE_HOME/brickyard/`, outside your working tree.
- **What cannot be rebuilt is kept apart.** Test results, waivers and bugs sit in a [second database](docs/guide/reference.md#index) that no index rebuild touches.
- **Its recall is measured.** `brickyard eval` scores `find` on labelled questions, and CI fails below the baseline.

Every command and its options are in the [reference](docs/guide/reference.md).

## Use code you already have

`brickyard take` copies a part into another project with the helpers it uses, its packages, its tests and its licence,
and records where it came from.

```sh
brickyard take slugify --into ../app --dry-run   # the full list: files, packages, tests, unresolved names
brickyard take slugify --into ../app --copy
```

It refuses code without a licence, asks before it makes a second copy of code the project could depend on, and writes
nothing while a name cannot be resolved unless you pass `--allow-unresolved`. It works on Rust, Python, TypeScript and JavaScript. See the
[reference](docs/guide/reference.md#take).

## Code you did not write

`brickyard references` keeps public repositories in a separate store, for when you want to see how others did something. It reads the code and never builds or runs it.

```sh
brickyard references add https://github.com/BurntSushi/memchr --topic "substring search"
brickyard references find "find the first occurrence of a byte in a slice"
```

Every hit ends in `[repo@commit licence]`, with a note when the licence is copyleft or not recognised. Read such code for ideas; do not copy it.

## How it works

tree-sitter splits each file into parts. SQLite keeps them with a full-text index over names, signatures, doc comments
and paths, so `find` is a word search with ranking, not a model. Each part also gets a shape hash: its code with names
and literals renamed away. `dups` and the copy refusal compare those. Before each answer only the files that changed
are read again. More in [how it works](docs/guide/how-it-works.md).

## What it does not do

- It searches words, not meaning: no embeddings. It reads the words inside a function and matches other forms of them,
  but a question phrased in words the code does not use can still miss.
- It does not run code, so it cannot tell that two differently shaped functions behave the same.
- The copy check is not proof against renaming. In C#, renaming a lambda parameter (`d =>` to `v =>`) was enough to
  get the example above accepted.
- `rename` changes only the callers it can resolve exactly. Renaming `CheckLuhnDigit` in `attest` left its
  `[by-name]` callers on the old name ([#54](https://github.com/Egoushka/brickyard/issues/54)), so build after a rename.
- It has no server process, web page or UI: the command line and the MCP server are the whole interface.
- It splits only the languages above into parts. Any other text file is searched as text.

## Where it is going

| Direction | State | Source |
|---|---|---|
| Find, show, `dups`, checked changes, claims and audit | Works today (release 1.0.0) | [reference](docs/guide/reference.md) |
| `text`, `callers`, `check` of a whole change before it lands, `twins`, `references`, added languages, bug records | Works today in a build from source, not released | [reference](docs/guide/reference.md) |
| Better ranking: test names and one-line types can outrank the function that does the job | Planned | [#35](https://github.com/Egoushka/brickyard/issues/35), [#39](https://github.com/Egoushka/brickyard/issues/39) |
| Run two parts on the same inputs to confirm or reject that they are copies | Planned | [design, phase P3](docs/superpowers/specs/2026-12-08-brickyard-design.md#phases) |
| Describe a part as a contract, then accept a rewrite only if its examples and the tests pass | Planned | [design, phase P4](docs/superpowers/specs/2026-12-08-brickyard-design.md#phases) |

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
