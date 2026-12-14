#!/usr/bin/env bash
# The outsider check acts as a stranger with no token, so it must not depend on the GitHub REST API (anonymous limit shared,
# HTTP 403 on 2026-12-13, run 49140669419). Same rule as tests/outsider_script.rs, runnable without a Rust toolchain.
set -eu
script="$(dirname "$0")/../.github/outsider.sh"
code=$(grep -v '^[[:space:]]*#' "$script")
if printf '%s\n' "$code" | grep -q 'api\.github\.com'; then echo "FAIL: outsider.sh calls api.github.com"; exit 1; fi
if printf '%s\n' "$code" | grep -q 'GH_TOKEN'; then echo "FAIL: outsider.sh uses GH_TOKEN"; exit 1; fi
printf '%s\n' "$code" | grep -q '/releases/latest' || { echo "FAIL: outsider.sh does not read the release page redirect"; exit 1; }
echo ok
