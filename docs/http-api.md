# Server HTTP API and frontend contract generation

Owner-required direction recorded on 2026-11-11. The Rust server now exports versioned OpenAPI 3.1 from registered HTTP handlers, and the Vue frontend generates its TypeScript transport types from that artifact. Implemented OpenAPI management surfaces are `listDevices`, `getDevice` and `listTerminals`; they accept either the independently derived autonomous local-API Bearer or a verified same-origin browser OIDC/BFF session (when configured), and always require current per-device grants. The additional device-local `/devices/{device_uuid}/{port}/mcp` and `/devices/{device_uuid}/{port}/http/{path...}` Gateway routes are ordinary authenticated HTTP/MCP passthroughs, not UI management DTOs or a second OAuth provider. [HTTP proxy](http-proxy.md) owns this public transport contract, separate from generated inventory OpenAPI. The OIDC/BFF login/callback/session/logout source is implemented and locally tested, but no real ZITADEL browser login, public HTTPS ingress or provider app registration has been accepted. Browser requests to device-local HTTP Gateway routes additionally require an exact Origin and session-bound CSRF token, including GET. Terminal mutations and complete device interoperability are not yet demonstrated.

## Browser navigation and session failures

`GET /auth/login` and `GET /auth/callback` are browser navigation endpoints.
Successful callback issues only the opaque secure session cookie and redirects
with 303 to `/devices` (or `/devices?pairing=<UUID>` when the validated
pairing locator was captured in the one-use login state); failure clears the
temporary login cookie and redirects
with 303 to `/devices?auth_error=` followed by one fixed category: `failed`,
`cancelled`, `unavailable`, `busy` or `unconfigured`. No arbitrary provider
message or redirect is reflected. API session reads preserve HTTP semantics:
`/auth/me` returns 200 with a verified session, 401 without a session, 404
when browser OIDC is disabled, or 503 for an unavailable session store.
`POST /auth/logout` retains the exact Origin/CSRF boundary and 204 on success.
Neither an error redirect nor any UI state grants access. All auth responses
use no-store and no-referrer; callback access logs omit query and Referer.

## Self-service device registration and removal

The generated OpenAPI includes browser-session-only pairing operations.
`GET /api/v1/pairings/{pairing_uuid}` returns the pending device preview
without its one-time code. `POST /api/v1/pairings/{pairing_uuid}/confirm`
requires the exact configured Origin, the session CSRF header and JSON
`{"verification_code":"…"}`. Only confirmation consumes the transaction and
commits an approved device and account grant. The confirmation response is
204; malformed codes, missing/expired requests and conflicts return bounded
400/404/409 responses. The code is independently delivered on the live
device socket, not carried in the URL or returned by the browser API.

`DELETE /api/v1/devices/{device_uuid}` uses the same browser mutation
boundary and unlinks only the current account, returning 204. Other
accounts and device files are untouched; absent/inaccessible grants are
masked as 404. Explicit device-side re-pairing restores only a previously
self-removed grant for the same approved key. Administrative revocation
remains independent. No local technical Bearer or forwarded identity can
substitute for a browser session on these endpoints.

`DELETE /api/v1/devices` unlinks the current account's active grants as a
single audited transaction, including devices outside the loaded inventory
page. It uses the same browser mutation boundary and returns 204, including
an empty account. The operation applies to the grants selected in the
transaction; a subsequent registration or explicit re-pair can add access
again. At most 1000 active grants may be removed in one transaction; larger
sets return 400 without changes. Persistence conflicts or failures return
503 without partial removal. Other accounts, device registration and
administrative revocations are unchanged.

The read-only inventory reports `suspended` for an administratively disabled
device. Connectivity is offline, generation null and all current capabilities
false while suspended. Suspend/resume is available only through the existing
privileged local server CLI; the ordinary browser session and per-device grant
do not authorize global device lifecycle mutations.

## Account activity

`GET /api/v1/activity` requires a verified browser session and returns at
most 100 newest events for the exact issuer/subject of that session.
Lifecycle events reuse the existing audit facts attributed to that actor.
Completed MCP responses record a fixed operation name, result classification,
elapsed server-side milliseconds, time and optional caller-supplied device UUID.
No command text, arguments, file paths, file contents, output, or credentials
are stored. Tool success is not the eventual process exit status.

Migration M0004 creates a separate durable operation journal with indexed
account/time ordering. The single server writer retains at most 1000 operation
summaries per account and 10000 globally, evicting oldest summaries. Lifecycle
audit is not pruned by this journal. Recording is best-effort with a 250 ms
budget; failure to record never changes a completed MCP response into a
retryable failure. It is not a complete forensic log, and cancellations before
a response are not recorded. Ephemeral servers do not expose durable history.
The cabinet loads activity on demand, without a periodic polling task.

After successful pairing, the cabinet follows only the newly registered
device for a bounded 15-second interval and stops on connection, lost access,
another inventory action, or page exit.

## One boundary, one schema owner

The server HTTP presentation adapter owns request/response DTOs, paths, status/error models, pagination/limits and authentication requirements. Expose the same application use cases used by MCP; do not duplicate domain policies in web handlers or the frontend. Inner Rust layers do not import OpenAPI derives, Axum types or generated TypeScript models.

Use [Utoipa with its Axum integration](https://docs.rs/utoipa-axum/latest/utoipa_axum/) as the first implementation candidate to derive/export the specification from typed HTTP DTOs and registered handlers. Verify compatibility with the pinned Rust/Axum stack and the export format before adopting exact versions. Avoid a separately maintained handwritten schema that can disagree with the actual routes. This candidate is not a new Cargo dependency yet.

Keep three contracts distinct:

| Boundary | Contract |
| --- | --- |
| Operator UI to server HTTP management API | OpenAPI and generated TypeScript transport types |
| AI/MCP consumer to server | Official rmcp JSON-RPC/tool schemas |
| Device client to server | One versioned Protobuf schema over gRPC and WSS |

OpenAPI does not replace MCP discovery, Protobuf or stream/session protocols. Any UI terminal/event stream needs its own typed framing, authorization, limits and reconnect contract; HTTP DTO generation alone does not specify a WebSocket stream.

## Reproducible generation

The first API implementation must provide a deterministic schema export that works without a running database, identity provider, device or production server. Commit the exported artifact under `shared/contracts/http/openapi.json` when it exists. Use stable operation IDs and explicit UUID, timestamp, nullable/optional, pagination and error conventions. Represent integers that may exceed JavaScript's safe range using a documented lossless encoding.

Generate transport types from that artifact with [openapi-typescript](https://openapi-ts.dev/introduction), then consume them through a typed HTTP client such as [openapi-fetch](https://openapi-ts.dev/openapi-fetch/). The proposed generated output is `services/frontend/src/shared/api/generated/schema.d.ts`, isolated from handwritten FSD entity models. A generated API schema is not the frontend domain model: owning adapters map transport data into their UI models. Do not hand-maintain copies of request/response interfaces or edit generated output.

Pin exporter/generator versions and serialize deterministically. Hook/CI acceptance exports the current server schema, regenerates types into temporary outputs and compares against both committed artifacts. Missing output, generation failure or any diff fails the gate. A fresh checkout must reproduce the artifacts without contacting a mutable deployed API. Check compatibility of intentionally changed contracts and require a version/migration decision for breaking changes; a synchronized generated file is not proof of backward compatibility.

Generated TypeScript provides static contracts, not runtime validation or authorization. Validate server inputs and security-sensitive external data at boundaries; choose runtime response validation where untrusted or independently versioned data needs it. Keep credentials out of specifications, examples and generated files.

## Proposed first contract and boundary conventions

Freeze one meaningful read-only inventory contract before a remote-control UI. These paths/fields are joint server/frontend proposals for design review, not implemented endpoints or generated schemas:

| Operation | Request | Response/authorization |
| --- | --- | --- |
| `listDevices` | `GET /api/v1/devices`; `limit` 1..100, default 50; optional opaque `cursor` | `{items: DeviceSummary[], next_cursor: string|null}`; list only authorized devices, including offline ones |
| `getDevice` | `GET /api/v1/devices/{device_uuid}` | `DeviceSummary`; absent/inaccessible device both use masked 404 |
| `listTerminals` | `GET /api/v1/devices/{device_uuid}/terminals` | Read-only terminal session inventory with explicit UUIDs, lossless decimal PID/output offsets and nullable exit code; requires authorized, online terminal-capable device |

Proposed required `DeviceSummary` fields: `device_uuid` (UUID string), `label`, `platform` (`os: windows|linux|unknown`, `architecture: string`), `enrollment_status` (`pending|approved|suspended|rejected|revoked`), `connectivity` (`online|offline`), `last_seen_at` (UTC RFC3339 string or null), `capabilities` (`terminal`, `files`, `http_proxy` booleans) and `connection_generation` (decimal string or null). Required-nullable and optional fields are distinct. Capabilities describe current effective negotiated availability; offline execution is unavailable, regardless of cached advertised support. Do not expose credential/key material or infer online status from a stale UI record.

Encode UUIDs as strings and potentially unsafe JavaScript integers (u64 sizes/offsets/generation/cursors) losslessly as documented decimal strings. The proposed error envelope is `{code,message,request_id,retry,details}` with code-discriminated bounded details and retry `never|safe_read|same_operation`; messages are display-only. Use 400 for malformed/invalid input, 401 for unauthenticated callers, masked 404 for inaccessible ordinary reads, 403 for denied administration, 409 for conflicts/stale resources, 429 for bounded concurrency/resource rejection and 503 for unavailable execution targets. Inventory may return offline records normally. Tests must prove errors do not reveal hidden device metadata.

Additional route families remain proposed under `/api/v1`: caller/session status; enrollment approval/rejection and device revocation; per-device access grants; terminal start/input/output/termination beyond the implemented read-only session listing; upload/download transfers with bounded chunks/status/completion/cancellation; proxy sessions/open/request/close/list; and optional asynchronous operation lookup. There is no proxy-enable endpoint, DeviceGroup or generic Action registry. Freeze each family's concrete paths, DTOs and final/202/error behavior before its implementation.

For deduplication-sensitive mutations, a boundary idempotency key scoped to caller/device/request fingerprint maps to a server-generated operation UUID. Same key with changed payload conflicts. Return a final outcome when known, 202 plus operation UUID only for genuinely asynchronous work, and an explicit indeterminate outcome when a mutation may already have occurred. A retry hint is not authorization to repeat an ambiguous mutation.

UI output delivery needs its own typed stream contract: resource UUID, reader cursor, event kind, bounded payload, gap/exit/error, authorization renewal, cancellation and reconnect. Authenticated HTTP streaming/SSE output plus typed POST input is the initial candidate; choose WebSocket only with demonstrated duplex requirements and reviewed session/auth lifecycle. UI streams are distinct from device WSS, MCP sessions and proxy sessions.

## Contract-first behavior and TDD

Before implementing an endpoint, define its acceptance examples and write failing tests for the agreed status, response shape and error/authorization behavior. Then implement its use case and adapter. Test real handler routing/serialization against the exported contract, including denied callers, invalid identifiers, limits and documented errors. Build frontend adapter/component tests from that same contract and explicit error cases rather than duplicated handwritten DTOs.

The first end-to-end UI slice must demonstrate server schema export, deterministic TypeScript generation, a typed call through the real HTTP adapter and browser-visible success/denial/error handling. Independent client/server Rust builds and both device transports remain required. No current bootstrap smoke check proves this contract is implemented.
