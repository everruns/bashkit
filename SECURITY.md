# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in Bashkit, please report it responsibly.

**Do not open a public GitHub issue for security vulnerabilities.**

Instead, please email security issues to: **security@everruns.com**

Include:
- Description of the vulnerability
- Steps to reproduce
- Potential impact
- Any suggested fixes (optional)

## Response Timeline

- **Acknowledgment**: Within 48 hours
- **Initial assessment**: Within 7 days
- **Resolution target**: Within 30 days for critical issues

## Scope

This security policy applies to all first-party packages published from this repository:
- Core Rust crates: `bashkit`, `bashkit-cli`, `bashkit-scripted-tool`, `bashkit-capi`
- Embedded runtime helper crates: `bashkit-cpython-wasm`, `bashkit-monty`, `bashkit-monty-types`
- Language bindings: `bashkit` on PyPI (`crates/bashkit-python`), `@everruns/bashkit` (`crates/bashkit-js`), and `@everruns/bashkit-wasm` (`crates/bashkit-wasm`)
- Official examples and documentation

## Security Model

Bashkit is designed as a virtual interpreter. Key security boundaries:

| Boundary | Protection |
|----------|------------|
| Filesystem | Virtual filesystem by default, no real FS access |
| Network | Allowlist-based HTTP access control |
| Resources | Configurable limits on commands, loops, recursion |
| Commands | No shell escape, no external process execution |

### Threat Model & Known Limitations

- [Threat Model](knowledge/security/threat-model.md) — cataloged threat IDs (`TM-*`), mitigations, and test coverage
- [Known Limitations](knowledge/operations/limitations.md) — documented gaps and intentional compatibility differences

## Supported Versions

Bashkit is pre-1.0. Security fixes are released on the latest minor version line.

| Version | Supported |
|---------|-----------|
| Latest `0.x` release | Yes |
| Older `0.x` releases | No |

## Acknowledgments

We appreciate responsible disclosure and will acknowledge security researchers who report valid vulnerabilities (with permission).
