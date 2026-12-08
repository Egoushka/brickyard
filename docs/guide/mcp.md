---
title: "MCP server"
description: "Run brickyard as an MCP server over stdio and use its four tools: find, show, dups and refresh."
order: 5
section: "Reference"
---

## Start the server

```bash
brickyard mcp --root /path/to/repo
```

The server speaks MCP over stdio. It takes the same global options as the other commands (`--root`, `--db`), described in [Reference](reference.md). Its instructions to the client read: "brickyard: a database of this repo's code parts. Before writing a function, call find with what it should do; reuse a hit via show."

## Client configuration

Add this to the MCP servers of your client, with the path of the repository you want indexed:

```json
{"command": "brickyard", "args": ["mcp", "--root", "/path/to/repo"]}
```

`brickyard` must be on the `PATH` of the client. `cargo install --path .` puts it in Cargo's bin directory (see [Quickstart](quickstart.md)).

## Tools

Every tool refreshes the index before it answers. The output is the same text as the command line prints. If something fails, the tool returns text that starts with `error: ` and the message.

### find

Find existing code parts by what they do. The tool's own description tells the agent to call it before writing a new function.

| Argument | Type | Meaning |
|---|---|---|
| `query` | string, required | What the code does, in plain words or identifiers. |
| `kind` | string, optional | `fn`, `method`, `class`, `struct`, `trait`, `interface`, `type`, `enum` or `impl`. |
| `lang` | string, optional | `rust`, `python`, `typescript`, `javascript`, `go` or `csharp`. |
| `limit` | number, optional | Exact number of results. Omit it to cut at the largest score drop. |

### show

Show the current source of one part.

| Argument | Type | Meaning |
|---|---|---|
| `at` | string, required | `path:line` from a find result, or a part's (qualified) name. |

### dups

Groups of same-shape parts, most duplicated lines first.

| Argument | Type | Meaning |
|---|---|---|
| `all` | boolean, optional | List every group instead of cutting at the largest drop. |

### refresh

Re-index changed files now and report the counts, followed by the stats line. It takes no arguments. The other tools already refresh first, so you rarely need it.

## Check that it works

Ask your client to list the server's tools. You should see `find`, `show`, `dups` and `refresh`. A call to `find` returns lines like `path:start-end kind name  signature`. If the server does not start, see [Troubleshooting](troubleshooting.md).
