#!/usr/bin/env bash
# Whether the change that CI runs for needs a check of ci-verdict.toml: writes `<check>=true` or `<check>=false` to
# $GITHUB_OUTPUT. In doubt, it does. Needs `ci-verdict` on the PATH, a checkout with a pull request's merge commit and its
# first parent, and GH_TOKEN. For CI only: its fetch makes the clone shallow.
#
#   scripts/needs-check.sh macos
set -euo pipefail
check=$1

base=HEAD^1
# A push is compared with the last push whose run was green, not with the one before: after a red check, a change to a
# doc must not turn main green, and a push replaced while waiting was never judged.
if [[ "$GITHUB_EVENT_NAME" == push ]]; then
  green="repos/$GITHUB_REPOSITORY/actions/workflows/ci.yml/runs?branch=main&event=push&status=success&per_page=1"
  base=$(gh api "$green" --jq '.workflow_runs[0].head_sha // empty') || base=
  if [[ -n "$base" ]]; then git fetch --quiet --depth=1 origin "$base" || base=; fi
  echo "last green push: ${base:-not found}"
fi
# ci-verdict writes the output itself, and only once it has an answer.
if [[ -z "$base" ]] || ! ci-verdict plan --base "$base" --check "$check"; then
  echo "::warning::could not tell what changed, so $check runs"
  echo "$check=true" >>"$GITHUB_OUTPUT"
fi
