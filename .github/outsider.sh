#!/usr/bin/env bash
# Clean-install check: acts as a stranger on a bare machine. Fresh HOME, an empty working directory, a bare PATH, nothing
# from this checkout. Installs the latest published release with its install.sh, runs brickyard once, then `brickyard doctor`.
# Exit 0 only when every step worked. No published release is a failure, not a skip.
# No token and no GitHub API call: a stranger has neither.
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

# The latest tag comes from the public release page redirect, not the REST API: the API answers 403 to anonymous callers on a
# shared runner IP once its small hourly limit is gone (outsider run 49140669419, 2026-12-13), and a stranger has no token.
echo "== latest release of $REPO"
final=$(curl -sSL -o /dev/null -w '%{http_code} %{url_effective}' "https://github.com/$REPO/releases/latest") \
  || fail "could not reach github.com"
code=${final%% *}
url=${final#* }
case "$url" in
  */releases/tag/*) tag=${url##*/releases/tag/} ;;
  *) fail "$REPO has no published release yet; there is nothing to install (HTTP $code, $url)" ;;
esac
[ -n "$tag" ] || fail "the latest release has no tag"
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
