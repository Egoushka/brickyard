#!/bin/sh
# Writes the list of commands in docs/guide/reference.md from the program's own --help.
#
#   sh .github/reference.sh PATH/TO/brickyard           rewrite it
#   sh .github/reference.sh PATH/TO/brickyard --check   fail when it differs (tests/reference.rs runs this)
set -eu

src=$(cd "$(dirname "$0")/.." && pwd)
doc=$src/docs/guide/reference.md
bin=$1
begin='<!-- commands: written by .github/reference.sh from --help, do not edit -->'
end='<!-- /commands -->'
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

help_of() { "$bin" "$@" --help </dev/null; }

# The long options of the program itself: they are listed once, not under every command.
everywhere=$(help_of | sed -n 's/^ *\(-[A-Za-z], \)\{0,1\}--\([a-z-]*\).*/\2/p' | grep -v '^version$' | tr '\n' ' ')

# A command's help without those options, blank lines at most one in a row and none at the end.
own_help() {
  help_of "$@" | awk -v everywhere="$everywhere" '
    BEGIN { n = split(everywhere, name, " "); for (i = 1; i <= n; i++) skip_these[name[i]] = 1 }
    { sub(/ +$/, "") }
    /^ *(-[A-Za-z], )?--[a-z]/ {
      option = $0; sub(/^ *(-[A-Za-z], )?--/, "", option); sub(/[^a-z-].*$/, "", option)
      skip = option in skip_these
    }
    /^[^ ]/ { skip = 0 }
    !skip { lines[++count] = $0 }
    END {
      # A heading left with nothing under it goes too.
      for (i = 1; i <= count; i++) {
        if (lines[i] == "Options:") {
          next_line = i + 1
          while (next_line <= count && lines[next_line] == "") next_line++
          if (next_line > count || lines[next_line] ~ /^[^ ]/) continue
        }
        if (lines[i] == "") { blank = 1; continue }
        if (blank && printed) print ""
        blank = 0; printed = 1; print lines[i]
      }
    }'
}

subcommands() {
  help_of "$@" | awk '/^Commands:/ { inside = 1; next } inside && /^[^ ]/ { exit } inside && /^  [a-z]/ { print $1 }' |
    grep -v '^help$' || true
}

section() {
  printf '\n### `brickyard %s`\n\n```text\n' "$*"
  own_help "$@"
  printf '```\n'
  for sub in $(subcommands "$@"); do
    section "$@" "$sub"
  done
}

{
  printf '%s\n\n## Every command\n\nEach also takes the options of `brickyard` itself:\n\n```text\n' "$begin"
  help_of | awk '/^Options:/ { inside = 1 } inside { sub(/ +$/, ""); print }'
  printf '```\n'
  for command in $(subcommands); do
    section "$command"
  done
  printf '\n%s\n' "$end"
} >"$work/block"

awk -v begin="$begin" -v end="$end" -v block="$work/block" '
  function put(   line) { while ((getline line < block) > 0) print line; done = 1 }
  $0 == begin { put(); skip = 1 }
  !skip { print }
  $0 == end { skip = 0 }
  END { if (!done) { print ""; put() } }
' "$doc" >"$work/doc"

if [ "${2:-}" = --check ]; then
  if ! diff -u "$doc" "$work/doc"; then
    echo "docs/guide/reference.md differs from --help: run sh .github/reference.sh PATH/TO/brickyard"
    exit 1
  fi
else
  cp "$work/doc" "$doc"
fi
