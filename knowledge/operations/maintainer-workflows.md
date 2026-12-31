---
type: Playbook
title: Maintainer Workflows
description: Shipping, maintenance, and merge rules for maintainers and the agents that work for them.
tags:
  - bashkit
  - operations
  - agents
  - process
---

# Maintainer Workflows

These rules and internal skills apply only to maintainers, and to agents that
work for them, with write access to `everruns/bashkit`. Contributors who work
from forks do not need them.

- **Pre-PR & shipping**: use the [ship skill](../../.agents/skills/ship/SKILL.md) for
  test coverage, affected benchmarks, artifact updates, review, and
  squash-merge. Resolve review findings and **never merge while CI is red**.
- **Maintenance**: use [maintain](../../.agents/skills/maintain/SKILL.md) for
  maintenance requests. The
  [maintenance playbook](maintenance.md#invocation-contract)
  defines the default scope and the analysis-only option.
- **Cloud sandbox setup**: for disposable Linux cloud sandboxes without `just`
  or `gh`, see [cloud agent setup](cloud-agent-setup.md).
- **Agent PR rules** ([full playbook](agent-pr-rules.md)),
  binding even with green CI and when asked to review, watch, or ship:
  - **Never merge external contributions.** A maintainer merges PRs from
    non-maintainers or forks by hand. Review, comment when asked, and report.
  - **Never merge with unaddressed review comments.** Every comment, from people
    or bots, is fixed, answered on its thread, or deferred by a maintainer.
  - **Never auto-reply to human-written comments.** Reply on your own only to
    bots; bring a person's comment to the maintainer with a suggested answer.
