# Remote Device Commander — agent entry map

This repository is an independent Rust client/server product for remote terminal
and file operations through MCP. It has a **partial authenticated terminal/MCP runtime** with a P-256 signed-key control/data WSS path behind a synthetic TLS-terminating edge for binary files and device-loopback HTTP, but is **not yet a deployable complete remote-control service**. The autonomous MVP uses one `RDC_ENCRYPTION_KEY` for purpose-separated metadata encryption and locally derived API authorization; no Briareus service token is needed. An authenticated HTTP Gateway with credit-backed SSE has passed a local full-binary MCP SDK → Gateway → signed-key WSS → RDC Client → local MCP server test. Hosted browser OIDC and public MCP OAuth with ChatGPT DCR have passed acceptance; full physical-device MCP operations, self-service pairing and release/security acceptance remain open. The [README](README.md) maps the current scope; source and tests own implemented behavior.

## Startup

1. Read this file and [README.md](README.md) to identify the project and current
   executable scope. Check the relevant open GitHub Issue for task decisions.
2. Use the injected Account/Project instructions. Do **not** reread their source
   templates as an automatic prerequisite.
3. Select the relevant [AI Agent Workflow](https://github.com/ArthurKoba/ai-agent-workflow)
   skill from the routes below and read the **complete selected source**. Do not
   preload the entire skill library or copy its universal rules here.
4. Read only the project contracts and source needed by the current decision.
   If a mandatory source cannot be fully retrieved, stop dependent work rather
   than substituting a preview or guessing.
5. For new behavior, follow [TDD and verification ownership](docs/development.md#test-driven-development) in client, server and frontend. Read [frontend](docs/frontend.md) and [HTTP API](docs/http-api.md) contracts before their bootstrap; documented selections are not installed tooling.

## Mandatory Serena development gate

For **every repository implementation, code exploration, symbol edit, refactor, or source modification**, use the dedicated Serena MCP project for this repository and its Rust language server. Reuse the configured MCP connection `remote-device-commander` and the exact checkout across agents; do not start duplicate Serena servers for parallel chats. A wrapper may expose registration ID `remote-device-commander`; native Serena selects the checkout path/project name from `.serena/project.yml` (currently `remote-device-commander`). The wrapper registration ID and the native Serena project name both use the repository name; use the operations actually exposed by that surface. The authoritative checked-in Serena language selection is [`.serena/project.yml`](.serena/project.yml).

Before source work, confirm the selected Serena project is running, its Rust language server reports `ready`, and a symbol lookup works. Use Serena's semantic navigation and editing/refactoring tools for source changes. Run build, format, Clippy, and tests through the normal terminal/CI only as **verification**; terminals and Git APIs are not substitutes for Serena edits.

**Fail closed:** if Serena, rust-analyzer, indexing, or the required semantic operation is unavailable or fails, **stop affected development immediately**. Do not switch to shell text editing, raw file APIs, direct GitHub mutations, or another refactoring tool. State the concrete failure and resume without Serena **only after explicit task-specific permission from the project owner**. A previously granted exception is not blanket permission for subsequent tasks. Unaffected read-only research or infrastructure repairs may proceed.

Serena requires `rust-analyzer` from the approved toolchain on the host that sees the actual checkout. A shared server toolchain does not establish local Windows availability. Toolchain provisioning belongs to authorized infrastructure work. When frontend sources are introduced, configure and verify Vue/TypeScript language services for the same checkout too; a ready Rust LSP does not prove frontend semantic support.

## AI Agent Workflow routes

These links point to the canonical workflow library, not local copies.

| Task | Skill / playbook |
| --- | --- |
| New service design, requirements, acceptance before implementation | [New Project Playbook](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/playbook/new-project.md) |
| Bounded contexts, entities, Clean Architecture and DDD | [Software Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/README.md) → [Clean Architecture / DDD](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/clean-architecture-ddd.md) |
| Vue/TypeScript frontend, state and Feature-Sliced Design | [Frontend Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/frontend-engineering/README.md) → [Vue/TypeScript](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/frontend-engineering/vue-typescript.md) and [FSD](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/frontend-engineering/feature-sliced-design.md), as applicable |
| Repository maps, document ownership and just-in-time rule loading | [Context Engineering](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/context-engineering.md) |
| Toolchain, quality gates, tracked hooks and CI | [Project Bootstrap](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/project-bootstrap.md) |
| Git, commits, Issues, publishing directly to main when permitted | [Git Workflow](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/git-workflow.md) |
| Independent architecture/implementation acceptance | [Code Review](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/code-review.md) |
| Multiple agents, separate design/implementation/review functions | [Orchestration](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/orchestration/README.md) |
| Shell, SSH, Windows/Linux terminal actions or human-operated commands | [Terminal Operations](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/terminal-operations.md) |
| Observability and OpenTelemetry implementation | [Software Engineering / Observability](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/software-engineering/observability.md) |
| Packaging, production environment or release operations | [Services Deployment](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/services-deployment/README.md) |

When a skill router references a conditional module, load that complete
module only when its concern is in scope. Editing or creating a workflow
skill itself requires the upstream [Skill Authoring](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/skill-authoring.md) rules.
Do not create duplicate local skills or new prompt layers.

## Project authority and navigation

| Concern | Owning source |
| --- | --- |
| Product scope, workspace entry points | [README.md](README.md), [server workspace](services/server/Cargo.toml), [client workspace](services/client/Cargo.toml), [frontend package](services/frontend/package.json) |
| Conceptual entities, relationships and proposed application contracts | [System model (proposal)](docs/system-model.md); owner review in [Issue #2](https://github.com/KobaProduction/remote-device-commander/issues/2) |
| System boundaries, dependency direction | [Architecture](docs/architecture.md) |
| Frontend layers, UI stack, state and frontend quality requirements | [Frontend](docs/frontend.md) |
| HTTP API schema ownership and generated TypeScript boundary | [HTTP API](docs/http-api.md) |
| Protocol, terminal, file-transfer contracts | [Protocol](docs/protocol.md) |
| Reference MCP profiles, all-tool inventory and parity evidence | [MCP compatibility](docs/mcp-compatibility.md), [reference registry](docs/reference/mcp/registry.json) |
| Device-local HTTP reverse proxy and MCP streams | [HTTP proxy](docs/http-proxy.md) |
| Device enrollment, identity and authorization | [Security](docs/security.md) |
| Library decisions, database and telemetry strategy | [Stack](docs/stack.md) |
| OS/embedded support claims and build profiles | [Platforms](docs/platforms.md) |
| Checks and implementation acceptance | [Development](docs/development.md), [.github/workflows/ci.yml](.github/workflows/ci.yml) |
| Implementation details and current executable behavior | Source under `services/` (not narrative documentation) |
| Goals, open decisions, blockers, acceptance and handoffs | GitHub Issues; do not create a parallel Markdown backlog |
| Infrastructure state and credentials | Authorized external infrastructure source; never commit secrets |

**Design gate:** establish and review service boundaries, typed contracts,
failure behavior, dependencies, target constraints and measurable acceptance
criteria **before** expanding the runtime or building broad domain scaffolds.
Existing design documents are inputs to be validated against current owner
decisions, not evidence that the documented features are implemented. Resolve
material contradictions before dependent implementation.

The active MVP execution workspace is [Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10); [Issue #3](https://github.com/KobaProduction/remote-device-commander/issues/3) preserves the accepted plan history. The coordinator assigns explicit, nonoverlapping component file leases in this shared checkout. Server owns `services/server/**` (own Cargo workspace and lockfile); client owns `services/client/**` (own Cargo workspace and lockfile). Frontend owns `services/frontend/**` (own Bun package, lockfile, lint and browser tooling). No root package/Cargo workspace exists; shared wire, tooling, CI, deploy and publication have coordinated owners. Shared protocol, Git/index and publication operations each have one explicit owner. Never write the same shared file simultaneously; coordinate a bounded ownership transfer instead. All source actors use the same globally serialized Serena API, semantic tools and scoped TDD; do not start duplicate servers or create another checkout/worktree. Implementation and independent acceptance remain separate responsibilities, using the original goal/chat and exact contract revision. Current tooling contracts and staged gate obligations are in [Build tooling](docs/build-tooling.md).

## Repository workflow

- Work directly on `main` when it is currently unprotected and the chosen
  authorized Git transport permits it. Do not create feature branches or PRs
  by default. If protection or required reviews prohibit direct push, report
  that constraint; do not circumvent it.
- Keep the tracked pre-push hook active (see README). Run
  `scripts/verify.sh` before publication; CI independently checks the same
  gate. Confirm actual results rather than assuming a checked-in hook runs.
- Keep code, durable contracts and task state with their respective owners.
  Never treat an unsmerged experimental branch as the authoritative design.
- `local_context: OPTIONAL`. Obtain mutable environment state from authorized
  tools or untracked local context, never from guessed hostnames or paths.
