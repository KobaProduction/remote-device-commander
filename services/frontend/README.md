# Operator console

For the full local UI + isolated real API workflow, see [local UI development](../../docs/local-ui-development.md).

From `services/frontend/` run `bun install --frozen-lockfile --ignore-scripts`,
then `bun run dev`. Vite serves loopback only; its development API
proxy targets the local server at `http://127.0.0.1:9030`. Production uses the
same-origin `/api` boundary. No browser token entry or token persistence exists.

`typecheck`, `test` and `build` belong to `@rdc/frontend`.
Only versioned, validated theme and density preferences persist. Remote data
and operation outcomes must always come from the server.

The inventory uses the real server OpenAPI artifact and generated openapi-fetch client. `bun run check:api` regenerates in memory and fails on drift; `generate:api` prints the pinned generator + Biome output without modifying sources. The same-origin browser currently receives the server's real401 until the OIDC BFF session is configured; there are no production fixture rows.

The Button source comes from the official shadcn-vue new-york registry:
https://www.shadcn-vue.com/r/styles/new-york/button.json.
It uses the FSD style-helper alias and explicit props/default `asChild`
for Biome's SFC parser and TypeScript exact optional properties.

Biome checks all frontend sources. Three specific compatibility exceptions
apply: React hook ordering does not model Vue setup/Pinia; Vue's compiled
component exports are checked by mandatory vue-tsc because Biome's resolver
reports false missing exports; Vue Vapor is not enabled in this Vue3 stack.
FSD public entrypoints retain barrel exports. Steiger's insignificant-slice recommendation is disabled only for the accepted first device entity: its stable model/API/presentation boundary currently has one inventory route consumer. Steiger and vue-tsc enforce
imports; other applicable Biome rules remain active. Tailwind4 syntax is
enabled in the CSS parser.
