# Quality and operations

* [Testing Strategy](testing.md) - Test organization, patterns, fixtures, differential testing, and CI expectations.
* [Known Limitations](limitations.md) - Intentional gaps, partial features, and Bash and POSIX compatibility stance.
* [Documentation Architecture](documentation.md) - User documentation and Rustdoc guide organization, embedding, and maintenance.
* [Maintenance](maintenance.md) - Pre-release dependency, security, compatibility, and artifact maintenance requirements.
* [Maintainer Workflows](maintainer-workflows.md) - Shipping, maintenance, and merge rules for maintainers and the agents that work for them.
* [Agent Pull Request Rules](agent-pr-rules.md) - When coding agents may merge pull requests and reply to review comments.
* [Cloud Agent Setup](cloud-agent-setup.md) - Bootstrapping disposable Linux cloud agent sandboxes for maintainer work.
* [Release Process](release-process.md) - Versioning, validation, tagging, and publication to crates.io, PyPI, and npm.
* [Performance Results](performance-results.md) - Benchmark harnesses, result locations, naming, and publication contract.
* [Dependency Policy](dependencies.md) - Which third-party crates Bashkit keeps, which it trims, and which are deliberately not reimplemented in-house.
* [Oils Spec Pass Rate](oils-spec.md) - Upstream Oils spec suite (bash column) run through bashkit and real bash, one headline pass rate per run.
* [Evaluation Framework](eval.md) - LLM evaluation study design, dataset format, execution, and scoring.
