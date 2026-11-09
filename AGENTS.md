# AGENTS.md — Remote Device Commander

This is the mandatory entry map for AI agents working in this repository.
Read this file fully before making changes; it routes to the **smallest relevant**
project contracts and reusable task skills. It is not an additional universal prompt.

## Project authority

- [README.md](README.md): product scope, implemented status and entry points.
- [docs/foundation.md](docs/foundation.md): **implemented** crates, capabilities and limitations.
- [docs/architecture.md](docs/architecture.md): service boundaries, dependency direction, ownership.
- [docs/development.md](docs/development.md): Rust code rules, tests and acceptance requirements.
- [docs/protocol.md](docs/protocol.md): MCP vs. device transports, versioning and reliability.
- [docs/security.md](docs/security.md): enrollment, operator/service/device identities and permissions.
- [docs/stack.md](docs/stack.md): selected Rust ecosystem, OIDC, persistence and OpenTelemetry.
- [docs/platforms.md](docs/platforms.md): target profiles and evidence required for platform claims.

Read the complete project document(s) that govern the current work. In particular,
read architecture + development + the relevant domain contract before editing
domain/application structure. The target design in docs is **not** proof that a
runtime feature has been implemented.

## Reusable AI engineering skills: load on demand

The maintained reusable skill library is
[ArthurKoba/ai-agent-workflow](https://github.com/ArthurKoba/ai-agent-workflow).
Its [AGENTS.md](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/AGENTS.md)
is the routing authority **within that library**. Use its `main` branch links
as the current skill source; do not vendor or duplicate universal rules here.

Select the route by the **actual task**, not by the presence of a technology
name in the repository. Read the selected skill in full, then only its relevant
linked modules. If multiple disciplines are involved, combine the necessary
routes without preloading the whole library.

| Task | Selective workflow skill / entry |
| --- | --- |
| Clean Architecture, DDD, entities, boundaries, ports, use cases | [Software Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/README.md) → [Clean Architecture / DDD](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/clean-architecture-ddd.md) |
| Rust implementation, refactoring, backend behavior, tests | [Software Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/README.md); load only matching submodules |
| OpenTelemetry, tracing, logs, metrics | [Software Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/README.md) → [Observability](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/observability.md) |
| Toolchain, Rust workspace/bootstrap, lint, CI and Git hooks | [Project Bootstrap](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/project-bootstrap.md); **keep this repository's pinned Rust/Cargo contracts** |
| Git, issues, branches, commits, publication and pull requests | [Git Workflow](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/git-workflow.md); load commit/publication modules only for those operations |
| Independent technical review and acceptance | [Code Review](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/code-review.md) |
| Terminal/SSH/PowerShell operations or human-operated commands | [Terminal Operations](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/terminal-operations.md) |
| Deployment, Docker, server environments, migration, Coolify | [Services Deployment](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/services-deployment/README.md); select only matching scenario/adapter modules |
| Multi-agent coordination and handoff | [Orchestration](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/orchestration/README.md) |
| Agent bootstrap instructions, context routing and documentation ownership | [Context Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/context-engineering.md) |

For deployment and infrastructure changes, the reusable skill defines **method**;
live topology, access, environment values and deployment authority must be
verified separately. A skill link does not authorize a deployment, a code
change outside task scope, or installing tools on production nodes.

## Rust project boundaries and safety

- Maintain separate client/server domain, application, and runtime ownership.
  Dependency direction is `runtime/adapters -> application -> domain`; client
  must not gain heavy server dependencies through a shared crate.
- Keep MCP, HTTP, Protobuf, ORM, OIDC, OS APIs and concrete adapters outside
  domain/application crates; use typed ports, invariants and stable errors.
- Do not create empty adapters, placeholder features or claim runtime support
  from a passing bootstrap/unit test. Add implementation only with real behavior
  and corresponding acceptance checks.
- Preserve explicit approval, issuer-scoped access, denial by default,
  command idempotency and indeterminate outcomes; never imply exactly-once
  shell execution. Never log secrets or terminal/file contents by default.
- Use `docs/development.md` commands and pinned Rust toolchain for validation.
  Do not silently replace the Rust toolchain with defaults from another language.
- Before publishing, inspect actual branch/permissions/hooks and use the
  writer/reviewer division defined by the selected Git workflow and tools.

## Evidence, scope, and failure handling

Do not treat links or tool metadata as proof that a required skill was read.
When a skill is selected, retrieve its complete current content through an
available authoritative source (including any mandatory linked module), and
ensure no output chunk was truncated. If access fails, report the missing
source and stop only work dependent on that skill; continue independent tasks.

Account and project instructions, repository-specific contracts, and actual
tool permissions take precedence over generic cross-project examples. Do not
read source templates for universal prompts as a runtime prerequisite.
Keep this map concise and use just-in-time skill loading; update the route
when upstream skill paths move instead of copying entire skills into this repo.
