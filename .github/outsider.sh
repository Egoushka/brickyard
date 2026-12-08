#!/usr/bin/env bash
# Clean-install check: acts as a stranger on a bare machine. Fresh HOME, an empty working directory, a bare PATH, nothing
# from this checkout. Installs the latest published release with its install.sh, runs brickyard once, then `brickyard doctor`.
# Exit 0 only when every step worked. No published release is a failure, not a skip.
# Optional: GH_TOKEN raises the GitHub API rate limit; it is never required.
set -euo pipefail

REPO=Egoushka/brickyard
BIN=brickyard

fail() { echo "OUTSIDER-FAIL: $*" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

export HOME="$work/home"
mkdir -p "$HOME" "$work/empty"
cd "$work/empty"
export PATH=/usr/local/bin:/usr/bin:/bin
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME

command -v curl >/dev/null || fail "curl is required on the machine"

auth=()
[ -z "${GH_TOKEN:-}" ] || auth=(-H "Authorization: Bearer $GH_TOKEN")

echo "== latest release of $REPO"
code=$(curl -sS -o "$work/latest.json" -w '%{http_code}' ${auth[@]+"${auth[@]}"} \
  -H 'Accept: application/vnd.github+json' "https://api.github.com/repos/$REPO/releases/latest") \
  || fail "could not reach the GitHub API"
case "$code" in
  200) ;;
  404) fail "$REPO has no published release yet; there is nothing to install" ;;
  403 | 429) fail "GitHub API rate limit (HTTP $code); set GH_TOKEN and retry" ;;
  *) fail "GitHub API answered HTTP $code" ;;
esac
tag=$(sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' "$work/latest.json" | head -n 1)
[ -n "$tag" ] || fail "the latest release has no tag_name"
echo "latest: $tag"

echo "== install from the release asset"
curl -fsSL "https://github.com/$REPO/releases/download/$tag/install.sh" -o "$work/install.sh" \
  || fail "release $tag has no install.sh asset"
INSTALL_DIR="$HOME/.local/bin" VERSION="$tag" sh "$work/install.sh"
export PATH="$HOME/.local/bin:$PATH"
command -v "$BIN" >/dev/null || fail "$BIN is not on PATH after install"

echo "== version"
"$BIN" --version

echo "== first run: index a small repo and find a part in it"
mkdir repo
cat > repo/retry.rs <<'RS'
/// Retry a call with exponential backoff.
pub fn retry_with_backoff(attempts: u32) -> u32 {
    attempts * 2
}
RS
"$BIN" --root repo index
"$BIN" --root repo find retry backoff | grep -q 'retry_with_backoff' || fail "find did not return the indexed part"
"$BIN" --root repo stats

echo "== doctor"
"$BIN" --root repo doctor || fail "brickyard doctor reported a failed check"

echo "OUTSIDER-OK: $BIN $tag installed from the release and ran"
