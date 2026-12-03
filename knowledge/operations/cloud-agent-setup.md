---
type: Playbook
title: Cloud Agent Setup
description: Bootstrapping disposable Linux cloud agent sandboxes for maintainer work.
tags:
  - bashkit
  - operations
  - agents
  - setup
---

# Cloud Agent Setup

Maintainer guide for initializing disposable Linux cloud sandboxes (such as
Claude Code on the web or remote devboxes) where `just` and `gh` may not be
preinstalled. External contributors working locally do not need this setup;
follow [CONTRIBUTING.md](../../CONTRIBUTING.md) instead.

## Bootstrap

Run [`scripts/init-cloud-env.sh`](../../scripts/init-cloud-env.sh) to install
pinned, SHA-256-verified pre-built binaries (`just` and `gh`) on Linux
(`x86_64` and `aarch64`), configure the default `gh` repository (including
proxy-based git remotes), and verify GitHub CLI authentication:

```bash
./scripts/init-cloud-env.sh
just build
```

On macOS and Windows, install `just` and `gh` with your platform package
manager (`brew install just gh`, `cargo install just`, etc.).

## Optional Doppler secrets

CI no longer depends on Doppler, and `scripts/init-cloud-env.sh` does not
install Doppler by default. If a maintainer sandbox uses `DOPPLER_TOKEN`, pass
`--with-doppler` (or export `DOPPLER_TOKEN` before running the script) to
install the pinned Doppler CLI as well.

To load a single secret from Doppler when `gh` or an LLM example needs
credentials:

```bash
export GH_TOKEN=$(curl -fsS "https://api.doppler.com/v3/configs/config/secret?name=GITHUB_TOKEN" \
  -u "$DOPPLER_TOKEN:" | python3 -c "import sys,json; print(json.load(sys.stdin)['value']['raw'])")
```

Use the same endpoint with a different secret name (such as `OPENROUTER_API_KEY`
or `ANTHROPIC_API_KEY`) when running live LLM examples locally.

## See also

- [Agent Pull Request Rules](agent-pr-rules.md)
- [Maintenance](maintenance.md)
- [Testing Strategy](testing.md)
