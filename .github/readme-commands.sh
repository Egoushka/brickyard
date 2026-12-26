#!/bin/sh
# Runs every `brickyard` command README.md shows, in a small repository made for it.
#
#   sh .github/readme-commands.sh PATH/TO/brickyard
#       against a build: every command, and the number of MCP tools the README states.
#       Commands that need the network only have to exist, unless README_NETWORK=1.
#   sh .github/readme-commands.sh
#       against the latest release, installed with the README's own install line. A command the release
#       cannot run fails, unless the README names it in its "Not in the latest release yet:" paragraph.
#
# Commands are read from `sh`, `bash` and `console` blocks and inline code; a name or file they ask about is added
# to the repository. README_FILE checks another file.
#
# In that paragraph each `item` starts with a subcommand; other words must be among the arguments, and each
# UPPERCASE word stands for one argument the command must have at least (`show NAME NAME`: two targets or more).
set -eu

src=$(cd "$(dirname "$0")/.." && pwd)
readme=${README_FILE:-$src/README.md}
case $readme in /*) ;; *) readme=$PWD/$readme ;; esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

released=yes
online=yes
if [ $# -gt 0 ]; then
  BIN=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
  released=no
  [ "${README_NETWORK:-0}" = 1 ] || online=no
fi

export HOME="$work/home" XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" XDG_CONFIG_HOME="$work/config"
unset BRICKYARD_MANIFEST BRICKYARD_REFERENCES BRICKYARD_TASTE_LEDGER BRICKYARD_LANGUAGES
# Run from a git hook, these would point the fixture's git at the real repository.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY
mkdir -p "$HOME" "$work/repo/src" "$work/repo/workspace"

if [ "$released" = yes ]; then
  # The lines that name install.sh, from the first shell block that has any.
  awk '
    /^```/ { if (found) exit; fence = !fence; shell = fence && /^```(sh|bash)$/; more = 0; next }
    shell && (more || /install\.sh/) { sub(/^\$ /, ""); print; found = 1; more = /\\$/ }
  ' "$readme" >"$work/install-line"
  [ -s "$work/install-line" ] || { echo "README has no shell block with an install.sh line"; exit 1; }
  (cd "$work" && INSTALL_DIR="$work/bin" sh -e install-line)
  BIN=$work/bin/brickyard
fi
"$BIN" --version

# The repository the commands run in: it has what the README's examples name.
cp -R "$src/examples/taste" "$work/repo/workspace/taste"
taste_id=$(sed -n 's/^id = "\(.*\)"$/\1/p' "$work/repo/workspace/taste/taste.toml" | head -n 1)
cat >"$work/repo/src/config.rs" <<'RS'
/// Retries before giving up.
pub const RETRY_LIMIT: u32 = 3;

/// Where the settings are kept.
pub struct Store {
    path: String,
}

impl Store {
    /// Open the settings file.
    pub fn open(path: &str) -> Store {
        Store { path: path.to_string() }
    }
}

/// Parse a config file into key and value pairs.
pub fn parse_config(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
        .collect()
}
RS
{
  echo 'mod config;'
  echo 'fn main() {'
  echo '    let pairs = config::parse_config("name = demo");'
  i=0
  while [ $i -lt 40 ]; do
    echo "    println!(\"connection refused {} {}\", pairs.len(), $i);"
    i=$((i + 1))
  done
  echo '}'
} >"$work/repo/src/main.rs"
# `take` wants a part to copy and a licence that lets it.
cat >"$work/repo/slug.py" <<'PY'
import re


def slugify(title):
    """Turn a title into a lowercase slug."""
    return re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")
PY
cat >"$work/repo/LICENSE" <<'TXT'
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software, to deal in the Software without restriction, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.
TXT
# One line per command: "run" from a shell block, "span" from inline code (which may wrap over lines).
awk '
  function flush(   n, part, i) {
    n = split(text, part, "`")
    for (i = 2; i <= n; i += 2)
      if (part[i] == "brickyard" || part[i] ~ /^brickyard /) print "span\t" part[i]
    text = ""
  }
  /^```/ { flush(); if (fence) fence = 0; else { fence = 1; shell = ($0 ~ /^```(sh|bash|console)$/) }; next }
  fence {
    if (shell) {
      sub(/^\$ /, "")
      sub(/^.* -- brickyard /, "brickyard ")
      sub(/ +(\||>|&&|;) .*$/, "")
      if ($0 ~ /^brickyard /) print "run\t" $0
    }
    next
  }
  /^$/ || /^#/ || /^- / { flush() }
  { text = text " " $0 }
  END { flush() }
' "$readme" | awk '!seen[$0]++' >"$work/commands"

cd "$work/repo"
# What a command asks about has to exist: a name becomes a definition, a path a file.
tab=$(printf '\t')
while IFS=$tab read -r how line; do
  eval "set -- $line"
  case ${2:-} in show | callers | twins) ;; *) continue ;; esac
  shift 2
  for word in "$@"; do
    case $word in
      -* | [0-9]* | /* | *..* | REPO | repo:* | ID) ;;
      */* | *.rs | *.py | *.cs | *.ts | *.js | *.go)
        file=${word%%:*}
        [ ! -e "$file" ] || continue
        mkdir -p "$(dirname "$file")"
        case $file in
          *.cs) echo 'class Added { static int Twice(int x) { return x * 2; } }' ;;
          *.py) printf 'def added():\n    pass\n' ;;
          *.rs) echo 'pub fn added() {}' ;;
          *.go) printf 'package main\n\nfunc added() {}\n' ;;
          *) echo 'function added() {}' ;;
        esac >"$file"
        ;;
      *[!A-Za-z0-9_.]*) ;;
      *.*) printf 'class %s:\n    def %s(self):\n        pass\n' "${word%.*}" "${word##*.}" >>stubs.py ;;
      *) printf 'def %s():\n    pass\n' "$word" >>stubs.py ;;
    esac
  done
done <"$work/commands"
git init -q
git add -A
git -c user.name=readme -c user.email=readme@example.com commit -qm fixture
# `check --base origin/main` asks for a commit to compare with.
git update-ref refs/remotes/origin/main HEAD

awk '/^Not in the latest release yet:/{f = 1} f && /^$/{exit} f' "$readme" | tr '\n' ' ' |
  awk -F '`' '{ for (i = 2; i <= NF; i += 2) print $i }' >"$work/ahead"

# Is this command (its words after "brickyard") one the README says is not released?
listed_ahead() {
  while IFS= read -r item; do
    if awk -v item="$item" -v command="$*" 'BEGIN {
      n = split(item, want, " "); m = split(command, have, " ")
      if (want[1] != have[1]) exit 1
      for (i = 2; i <= m; i++) { seen[have[i]] = 1; if (have[i] !~ /^-/) args++ }
      for (i = 2; i <= n; i++) if (want[i] ~ /^[A-Z]+$/) need++; else if (!seen[want[i]]) exit 1
      exit !(args + 0 >= need + 0)
    }'; then
      return 0
    fi
  done <"$work/ahead"
  return 1
}

# The server answers a tool list; prints how many tools it has.
mcp_tools() {
  : >"$work/tools"
  {
    echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"readme","version":"0"}}}'
    echo '{"jsonrpc":"2.0","method":"notifications/initialized"}'
    echo '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
    # The server stops when its input ends: hold it open until the list is there, a minute at most.
    waited=0
    while [ $waited -lt 60 ] && ! grep -q '"inputSchema"' "$work/tools"; do
      sleep 1
      waited=$((waited + 1))
    done
  } | "$BIN" --root . mcp >>"$work/tools" 2>"$work/out" || true
  grep -o '"inputSchema"' "$work/tools" | wc -l | tr -d ' '
}

failed=0
while IFS=$tab read -r how line; do
  eval "set -- $line"
  shift
  words=$*
  # A span of subcommand words alone names a command: it has to exist. Anything else is run as written.
  mention=no
  if [ "$how" = span ]; then
    mention=yes
    for word in "$@"; do
      case $word in -* | *[!a-z-]*) mention=no ;; esac
    done
  fi
  left=$#
  while [ $left -gt 0 ]; do
    word=$1
    shift
    case $word in
      REPO) word=repo ;;
      repo:path:line) word=repo:src/main.rs:3 ;;
      ID) word=$taste_id ;;
    esac
    set -- "$@" "$word"
    left=$((left - 1))
  done
  ok=yes
  if [ "${1:-}" = mcp ] && [ $# -eq 1 ]; then
    [ "$(mcp_tools)" -gt 0 ] || ok=no
  else
    [ "$mention" = no ] || set -- "$@" --help
    if [ "$online" = no ]; then
      case ${1:-} in references | languages) set -- "$@" --help ;; esac
    fi
    "$BIN" "$@" </dev/null >"$work/out" 2>&1 || ok=no
    # Inline code may end in a flag to name it, without its value: the command then has to know the flag.
    if [ $ok = no ] && [ "$how" = span ]; then
      eval "last=\${$#}"
      case $last in --*) ! grep -q "a value is required for '$last " "$work/out" || ok=yes ;; esac
    fi
  fi
  if [ "$released" = yes ] && listed_ahead "$words"; then
    if [ $ok = yes ]; then
      echo "::warning::README says this is not released yet, and it runs: brickyard $words"
    else
      echo "not released yet: brickyard $words"
    fi
  elif [ $ok = yes ]; then
    echo "ok: brickyard $words"
  else
    echo "FAIL: brickyard $words"
    tail -n 5 "$work/out" | sed 's/^/    /'
    failed=$((failed + 1))
  fi
done <"$work/commands"

if [ "$released" = no ]; then
  said=$(sed -n 's/.*MCP server on stdio with \([0-9][0-9]*\) tools.*/\1/p' "$readme" | head -n 1)
  have=$(mcp_tools)
  if [ -n "$said" ] && [ "$said" != "$have" ]; then
    echo "FAIL: README says $said MCP tools, the server has $have"
    failed=$((failed + 1))
  fi
fi

echo "$(wc -l <"$work/commands" | tr -d ' ') commands, $failed failed"
[ "$failed" -eq 0 ]
