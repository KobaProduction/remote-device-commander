# Frontend architecture and tooling

The implemented operator UI lives in the standalone `services/frontend/` service with its own Bun lockfile, Vue/FSD layers, and static Nginx deployment. Browser OIDC/BFF login/logout and a same-origin memory-only account feature now exist in local source; real provider registration, HTTPS acceptance and privileged operator management screens remain incomplete. These architecture rules govern further frontend work.

## Selected stack

| Concern | Decision |
| --- | --- |
| Application | Vue 3 Composition API, `<script setup lang="ts">`, TypeScript, Vite and Vue Router |
| Package workflow | Bun, a pinned version and committed `bun.lock`; frozen installs in CI |
| Architecture | Feature-Sliced Design (FSD) |
| UI | [shadcn-vue](https://www.shadcn-vue.com/docs/installation/vite), with its compatible Tailwind CSS and primitive dependencies; use the Vue implementation |
| Shared state | Pinia with `pinia-plugin-persistedstate`; persistence is explicit per store and field |
| Formatting/lint | Biome with the strictest applicable rules and blocking diagnostics |
| Type checks | `vue-tsc` for SFC/template contracts and TypeScript checking for tooling/configuration |
| Tests | Vitest, Vue Test Utils and `@pinia/testing` for focused behavior tests; Playwright for browser acceptance |
| HTTP contracts | Generated TypeScript transport types and a typed client from [the server OpenAPI contract](http-api.md) |

Resolve compatible versions and commit the lockfile during actual bootstrap. Verify the selected tooling runs under pinned Bun on Windows and Linux; provision a compatible build-only Node runtime if a selected tool requires it. Browser tooling must not become a requirement on the managed Rust device. No package installation is part of this documentation change.

## FSD ownership

Dependencies point downward: `app -> pages -> widgets -> features -> entities -> shared`. A layer may import any lower layer, not just the adjacent one. Sibling slices do not import each other; consumers use a slice's public API, not its internal paths. An explicit type-only public entry can expose stable types without making private implementation public.

| Layer | Responsibility |
| --- | --- |
| `app` | Composition root: router, providers, Pinia/plugin installation, application shell and global styles |
| `pages` | Route-level composition and route parameters |
| `widgets` | Composition of independently meaningful screen blocks |
| `features` | User actions, forms, validation and action lifecycle |
| `entities` | UI-owned device/session/transfer models, domain-specific mappings and neutral representations |
| `shared` | Domain-agnostic UI primitives, technical HTTP transport and the isolated generated transport-contract module |

Use only necessary slices/segments (`ui`, `model`, `api`, `lib`, `config`). Place stores with the state owner, not in a global store dump. Keep generated wire schemas mechanically generated and isolated; handwritten entity models and DTO-to-view-model mapping belong in the owning `entities/*/api` or feature adapter. Shared transport code must not acquire handwritten business policies.

Configure shadcn-vue aliases to use `shared/ui` and scoped technical helpers. Generated component source becomes project-owned source and receives normal lint/type checks; generation is not a reason to exempt all UI files. Add components as needed instead of importing an entire unrelated design system.

Use [Steiger with the FSD plugin](https://github.com/feature-sliced/steiger) for structural/import enforcement. Prove coverage of aliases, `.vue` script imports, type-only imports and public APIs with valid and intentionally invalid fixtures. Close verified coverage gaps with a narrow complementary check; do not claim FSD enforcement from folders or Biome alone. Architecture lint does not replace review of whether business logic belongs to a given slice.

### Minimal meaningful first slice

The first foundation proposal is a read-only device inventory, using [the shared HTTP inventory contract](http-api.md#proposed-first-contract-and-boundary-conventions). Initial placement is `app` for bootstrap/providers/router and app preferences; `pages/devices/ui` for the route; `entities/device/api` for typed calls and DTO-to-UI mapping; `entities/device/model` for UI-owned device values; and `entities/device/ui` for neutral status/summary rendering. Use `shared/api` for transport/generated schemas and `shared/ui` plus `shared/lib/style` for the actually used shadcn-vue primitives/helpers. A small unique screen does not require speculative widgets/features.

The generated schema module in Shared is an explicit transport-boundary exception: it remains mechanical wire data and must not collect handwritten domain models, policy/selectors or entity rendering. Components consume the owning UI model. Contract-derived fixtures may exercise the foundation before real API integration, but must be visibly identified as test/development fixtures; they cannot establish authenticated HTTP or remote device acceptance.

### Semantic and checker coverage

Before frontend source work, the same actual checkout needs approved Vue and TypeScript language services in Serena: ready status, SFC/TS symbol lookup, SFC-to-TS reference navigation and an intentional template diagnostic. The current checked-in language selection is Rust only. Provisioning Vue/Volar and companion TypeScript services can require build-host dependencies and is a separate authorized infrastructure operation; do not silently install them or bypass Serena for unsupported edits/new files.

Architecture negative fixtures must exercise aliases, ordinary/setup SFC imports, type-only imports, dynamic imports/reexports and public API sidesteps. Pin and verify a released Steiger/FSD-plugin combination; upstream Vue parsing alone does not prove the selected release covers every case. Pinia test helpers stub actions by default: use a real store or `stubActions:false` when claiming store action behavior. Built-app browser smoke must check real startup/navigation, focus of used UI primitives, selective preference reload and absence of persisted secrets/live-resource payloads.

## Strict types, lint and complexity

Enable TypeScript `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`, `noUnusedLocals`, `noUnusedParameters` and `noFallthroughCasesInSwitch`. Type props/emits, composables, stores, API results and errors. Avoid explicit/implicit `any`, unchecked double casts and non-null assertions as escape hatches; external unknown data is narrowed and validated at boundaries. Run `vue-tsc` as a blocking check: a Vite bundle or linter is not proof of type correctness.

Biome must check first-party TypeScript, Vue SFCs and supported configuration/style files. Start with the broad applicable rule set supported by the pinned Biome schema (use `all` only where the selected release supports it); enable applicable stable rules as errors and review nursery/domain rules explicitly. Document each narrow exception with its reason. Configure `noExcessiveCognitiveComplexity` as an error with maximum 15, and fail CI on warnings as well as errors. Clippy and Biome scores are different implementations; the shared numerical limit is a project policy, not a claim of identical scoring.

[Biome's Vue support is experimental](https://biomejs.dev/introduction/language-support/), including the full-SFC opt-in. At bootstrap, verify the pinned release against real `<script setup lang="ts">`, template-used bindings and scoped styles before claiming full coverage. Missing Vue-specific checks require a narrow complementary checker or an explicit bootstrap blocker, not a whole-frontend exclusion. Do not run two competing formatters over the same files.

## State and persistence

Keep transient component state local; use Pinia for shared state with a clear owner. Persist only selected, non-sensitive preferences such as theme or view settings using the plugin's explicit [`pick` configuration](https://prazdevs.github.io/pinia-plugin-persistedstate/guide/config.html#pick). Do not enable whole-store persistence by default. Persisted data is untrusted input: validate/version hydration, recover from corrupt or unavailable storage, and clear user-scoped state on logout or account change. Device status, authorization, live sessions and operation success must be reconciled with the server after reload.

The account feature presents a single sign-in panel rather than a duplicate
inventory denial. It maps the bounded [browser navigation error categories](http-api.md#browser-navigation-and-session-failures)
to local, actionable messages; unknown URL values are ignored, and raw provider
payloads never enter the interface. A new login starts a fresh server-owned
transaction. Network/session unavailability, unconfigured OIDC, and explicit
provider denial remain separate states.

Browser identity/storage requirements belong to [security](security.md#browser-ui-and-persisted-state). A UI permission check is presentation convenience; the server authorizes every action.

## Bootstrap acceptance

Before the first frontend feature, wire format/lint, SFC and tooling type checks, FSD checks, focused behavior tests, production build and OpenAPI generation-drift checks into the common pre-push and CI contract. Add a browser smoke path for application startup/navigation and behavior acceptance as features arrive. Missing expected packages, schemas, tools or checks must fail that gate rather than silently skipping it.

Follow [TDD](development.md#test-driven-development) for UI behavior, stores and adapters. Prove rejection of excessive complexity, unsafe types, forbidden imports and stale generated contracts using isolated negative fixtures during bootstrap. This acceptance has not been executed: `services/frontend`, its package scripts, Bun lockfile and all frontend gates are still absent.
