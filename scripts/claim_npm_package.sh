#!/usr/bin/env bash
# Prepare a new npm package name for publish-js.yml, or for publish-add-ons.yml if
# it is the name of an add-on (contrib/*/node). Run by a member of the
# everruns npm organization, once per name:
#
#   npm login
#   scripts/claim_npm_package.sh @everruns/bashkit-linux-x64-gnu ...
#
# npm accepts a trusted publisher only for a package that exists, so this
# publishes an empty 0.0.0 first and then allows the workflow to publish.
# Safe to run again: a name that exists keeps its versions.
set -euo pipefail

if [ $# -eq 0 ]; then
  echo "usage: $0 PACKAGE..." >&2
  exit 2
fi

# `npm trust` needs npm 11.15.
npm=(npx --yes npm@12.2.3)
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"

for name in "$@"; do
  case "$name" in
    @everruns/bashkit-markkit* | @everruns/bashkit-fetchkit* | \
      @everruns/bashkit-git* | @everruns/bashkit-llm*)
      workflow=publish-add-ons.yml ;;
    *) workflow=publish-js.yml ;;
  esac
  if [ -n "$("${npm[@]}" view "$name" name 2>/dev/null)" ]; then
    echo "$name exists"
  else
    cat > package.json <<EOF
{
  "name": "$name",
  "version": "0.0.0",
  "description": "Placeholder of a package for @everruns/bashkit.",
  "license": "MIT",
  "repository": { "type": "git", "url": "git+https://github.com/everruns/bashkit.git" }
}
EOF
    "${npm[@]}" publish --access public
  fi
  if "${npm[@]}" trust list "$name" --json | grep -q "$workflow"; then
    echo "$name already trusts $workflow"
  else
    "${npm[@]}" trust github "$name" --yes --file "$workflow" \
      --repo everruns/bashkit --allow-publish --allow-stage-publish
  fi
  sleep 2 # npm's advice against its rate limit
done
