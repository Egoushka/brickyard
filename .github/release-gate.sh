#!/usr/bin/env bash
# Refuses a release unless every named CI job succeeded on exactly the commit behind the tag.
# A job that did not run, was skipped or cancelled, failed or is still running counts as not successful.
set -euo pipefail

tag=${1:?usage: release-gate.sh TAG JOB...}
shift
if [ "$#" = 0 ]; then
  echo "release gate: no jobs named" >&2
  exit 2
fi

sha=$(gh api "repos/$GITHUB_REPOSITORY/commits/refs/tags/$tag" --jq .sha)
runs=$(gh api --paginate "repos/$GITHUB_REPOSITORY/commits/$sha/check-runs?per_page=100" \
  --jq '.check_runs[] | [.app.slug, .name, .status, .conclusion // "none"] | @tsv')

refused=0
for job in "$@"; do
  # One job can have several runs on a commit: all of them must have succeeded.
  seen=$(JOB="$job" awk -F '\t' '$1 == "github-actions" && $2 == ENVIRON["JOB"] { print $3 "/" $4 }' <<<"$runs")
  if [ -z "$seen" ]; then
    echo "release gate: '$job' did not run on $sha" >&2
    refused=1
  elif grep -qvx 'completed/success' <<<"$seen"; then
    echo "release gate: '$job' is not successful on $sha: $(tr '\n' ' ' <<<"$seen")" >&2
    refused=1
  else
    echo "release gate: '$job' succeeded on $sha"
  fi
done
exit "$refused"
