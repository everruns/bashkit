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

## See also

- [Agent Pull Request Rules](agent-pr-rules.md)
- [Maintenance](maintenance.md)
- [Testing Strategy](testing.md)
