#!/usr/bin/env bash
# Keep one GitHub issue with the latest findings of the nightly search.
#
# Decision: one issue, edited in place. A nightly run that filed its own issue
# would bury the tracker; an edit does not notify anybody twice. Nothing is
# written when there are no findings, and a person closes the issue: a random
# run that misses a bug does not show that it is fixed.
#
# Usage: GH_TOKEN=... issue.sh REPORT.md OWNER/REPO RUN_URL
set -euo pipefail
report=$1 repo=$2 run_url=$3
title='Nightly differential search: findings'

if ! grep -q '^### ' "$report"; then
  echo "no findings"
  exit 0
fi

body=$(mktemp)
# GitHub refuses a body over 65,536 characters; the run keeps the whole report.
{
  echo "Scripts that bashkit and bash 5.2 answer differently, each reduced to its smallest form. Updated by the [latest run with findings]($run_url), which also keeps the full report."
  echo
  echo "Fix the class, add it to a matrix in \`scripts/compat-matrix/matrices\`, and close this issue when the list is done. See \`scripts/compat-matrix/README.md\`."
  echo
  head -c 60000 "$report"
} > "$body"

number=$(gh api -X GET "repos/$repo/issues" -f state=open -f creator='github-actions[bot]' -f per_page=100 \
  | jq -r --arg title "$title" '[.[] | select(.title == $title and .pull_request == null)][0].number // empty')
if [ -n "$number" ]; then
  gh api -X PATCH "repos/$repo/issues/$number" -F body=@"$body" --jq .html_url
else
  gh api -X POST "repos/$repo/issues" -f title="$title" -F body=@"$body" --jq .html_url
fi
