---
title: "Brickyard"
description: "A code index for one repository: find what a function does, show its source, and list near-duplicates, from the command line or over MCP."
order: 1
section: "Get started"
---

Brickyard keeps a repository's code as a database of parts. A part is one definition: a function, method, class, struct, trait, interface, type, enum or impl block. Brickyard parses the files with tree-sitter, stores every part in a local SQLite database, and answers questions about it in one line per part.

## Who it is for

- A developer who wants to ask "is there already a function that does X?" before writing a new one.
- A coding agent that should look for existing code first. Brickyard runs as an MCP server (see [MCP server](mcp.md)) so the agent can call `find` and `show` itself.
- Anyone who wants a list of parts that differ only in names and literals (copy-paste clones).

## What it does

- `find` takes plain words or identifiers and returns the matching parts, best first.
- `show` prints the current source of one part.
- `dups` groups parts with the same shape, most duplicated lines first.
- Before each answer it re-indexes the files that changed, so the index is not stale.
- It reads Rust, Python, TypeScript, JavaScript, Go and C# files.

## What it is not

- Not a language server. It parses files without building the project, so it knows definitions, not types or references.
- Not a semantic search. Matching is by words in names, signatures, doc comments and paths. There are no embeddings.
- Not a service. It is one binary that runs on your machine. The index is a file on your disk and nothing is uploaded.
- Not released as a binary yet. You build it from source (see [Quickstart](quickstart.md)).

## Where to go next

- [Quickstart](quickstart.md): build it, index a repo, run the first query.
- [Add a language](languages.md): turn on a shipped language or describe a new one.
- [How it works](how-it-works.md): parts, hashes, the store and the refresh.
- [Reference](reference.md): every command and option.
- [MCP server](mcp.md): the tools and a client config.
- [Troubleshooting](troubleshooting.md): error messages and what to do.

The project is MIT licensed ([LICENSE](../../LICENSE)). Its design notes are in [the design spec](../superpowers/specs/2026-12-08-brickyard-design.md) and its decisions in [decisions.md](../../decisions.md).

## Report a problem

Open an issue at <https://github.com/Egoushka/brickyard/issues/new/choose>. Include:

- the output of `brickyard --version`,
- your operating system,
- the exact command you ran,
- the full output, including any `Caused by:` lines.
