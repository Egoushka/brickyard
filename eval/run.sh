#!/usr/bin/env bash
# A2: recall of `find` against eval/baseline.json, over the source at the commit in eval/corpus.
# The live source is scored too and only printed: there every new function moves the scores of all the others.
set -euo pipefail
cd "$(dirname "$0")/.."
commit=$(cat eval/corpus)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
git cat-file -e "$commit^{commit}" 2>/dev/null || git fetch --quiet --depth 1 origin "$commit"
mkdir "$tmp/tree"
git archive "$commit" | tar -x -C "$tmp/tree"
cargo build --release
bin="${CARGO_TARGET_DIR:-target}/release/brickyard"
echo "live source, not gated:"
"$bin" --root . --db "$tmp/live.db" eval eval/labels.toml
echo "pinned source ${commit:0:8}:"
"$bin" --root "$tmp/tree" --db "$tmp/pinned.db" eval eval/labels.toml --baseline eval/baseline.json
