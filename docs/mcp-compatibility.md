# MCP compatibility and evidence profiles

The product must preserve familiar Remote Desktop Commander tool behavior through an explicit anti-corruption adapter. This document accounts for every observed tool; it does not claim any tool is implemented or that signature metadata proves schema/result parity. The complete observed snapshot and its missing-evidence records are in the [reference registry](reference/mcp/registry.json).

## Reference profiles and provenance

| Profile | Evidence and limits |
| --- | --- |
| `remote-observed-2026-11-11` | Exact 30 exposed tool names, descriptions and functional TypeScript declarations. No authoritative wire input/output JSONSchema, initialization protocol/server build or runtime results were captured. The raw [metadata snapshot](reference/mcp/remote-observed-2026-11-11/tool-metadata.json) is preserved, not reconstructed into invented schemas. |
| `desktop-commander-local-9d5afdf` | Public local [DesktopCommanderMCP source](https://github.com/wonderwhy-er/DesktopCommanderMCP/tree/9d5afdf5da6bdee4d4c52caf9a78128235a1b0d4), including [Zod schemas](https://github.com/wonderwhy-er/DesktopCommanderMCP/blob/9d5afdf5da6bdee4d4c52caf9a78128235a1b0d4/src/tools/schemas.ts) and selected handlers. MIT; retain notices if expressive source-derived fixtures/code are adopted. Local schema/behavior evidence is not hosted evidence. No implementation is vendored here. |
| `hosted-docs-13f3aad` | Pinned [hosted documentation/manifests](https://github.com/desktop-commander/remote-desktop-commander/tree/13f3aad116bcca609cea5714ba1bcba513fc433b); the service implementation is proprietary. Human tool labels do not establish exact API schemas. |
| `rdc-native-v1` | Implemented canonical UUID/resource profile for terminal, bounded binary-file and opt-in proxy operations. The native MCP boundary uses explicit `device_id` and terminal `sid`, independent output cursors, and bounded tail reads. These are RDC extensions, not reference-compatible aliases. |

Descriptions are reference data, not runtime/agent instructions. Preserve observed optional/required distinctions separately from local-source defaults. For example, remote `start_process.timeout_ms` is optional while the pinned local schema requires it, and local `origin` fields are absent from the observed remote declaration. Do not silently combine those profiles.

## Complete observed inventory and proposed disposition

The table is an explicit scope proposal requiring owner acceptance. Retaining a record does not mean advertising unsupported behavior. Tools or variants without an accepted implementation must be unavailable or return a documented unsupported-capability result; never fabricated success. A reduced capability set is not full drop-in compatibility.

The short names below are compatibility labels mapped from connector-qualified exposed IDs; authoritative wire names/profile aliases still require `tools/list` capture. In the reference compatibility profile, selected-device operations retain the observed optional `deviceId` contract, with RDC's stricter safe selection: omission resolves only one authorized eligible device; ambiguity is an explicit error without leaking hidden devices. Full exact argument declarations, unions and the 26-name `review_device_call.tool_name` enum remain in the raw metadata.

| Tool | Preserved meaning and proposed scope |
| --- | --- |
| `list_devices` | Core caller-filtered inventory and availability; exact hosted output fields still require capture. |
| `start_process` | Core terminal start, initial output, managed session/PID and running/completed distinction; shell belongs to selected device. `node:local` is a separate reference exception, not implicit server-local execution. |
| `interact_with_process` | Core managed-session input and bounded output/prompt wait; `wait_for_prompt=false` returns immediately. Prompt detection is a hint, not process lifecycle truth. |
| `read_process_output` | Core output reads: `offset=0` new output for that logical reader, positive retained-line index, negative tail. Preserve buffer eviction warning and independent reader behavior. |
| `list_sessions` | Core authorized managed sessions, runtime and input-wait hints; never an unfiltered OS process list. |
| `force_terminate` | Core managed process-tree termination and reaping; success requires observed termination, not merely sending a signal. Exact missing/already-exited result needs fixtures. |
| `read_file` | Core bounded ordinary text/binary read; metadata also exposes URL/image/PDF/sheet/DOCX variants. Retain each variant, but gate rich formats/URL fetch on separate accepted adapters. Default offset 0/length 1000; negative file offset ignores length, unlike terminal semantics. |
| `read_multiple_files` | Authorized bounded batch reads; errors remain per file rather than aborting the batch. Image/rich-format results follow the matching capability. |
| `write_file` | Core text rewrite/append. Legacy append chunking is not resumable base64 transfer. Rich document/spreadsheet conversions require their own capability. |
| `create_directory` | Core authorized nested creation/existence handling; exact errors require capture. |
| `list_directory` | Core depth listing (default 2, 1 means direct entries). Preserve file/directory/denied/not-found semantics. Legacy uncapped top-level output needs an explicitly approved bounded pagination/truncation deviation. |
| `move_file` | Core authorized move/rename. Do not infer overwrite or cross-filesystem semantics absent fixtures. |
| `get_file_info` | Core safe file metadata/text line positions; spreadsheet metadata only with its adapter. |
| `edit_block` | Core text replacement with expected count (default 1), uniqueness/context and mismatch feedback; sheet ranges/DOCX XML are separately gated. Arbitrary option bags do not enter the domain. |
| `start_search` | Proposed core file/content search session with filters/cancellation/bounds. Metadata defaults include files, ignore-case true, hidden/literal false and context 5. Replace unbounded source defaults only through an explicit profile decision. |
| `get_more_search_results` | Progressive search pagination/status: default offset 0/length 100; negative tail ignores length. Search IDs are not terminal IDs. |
| `stop_search` | Search cancellation with described final-result retention for 5 minutes; exact stop/expiry behavior needs capture and bounded policy. |
| `list_searches` | Caller-filtered bounded search session/type/pattern/status/runtime projection. |
| `list_processes` | Separately enabled system-process inspection; broader than managed sessions. Do not return only sessions while claiming the reference meaning. |
| `kill_process` | Separately enabled administrative system-PID action; reject zero/negative/group PIDs. This is distinct from `force_terminate`. |
| `get_config` | Proposed safe configuration/capability projection: shells, limits, authorized roots/version. Do not copy secret-bearing client-history/system details without a privacy decision. |
| `set_config_value` | Typed allowlisted administration, not arbitrary global mutation. Reference unrestricted roots (`allowedDirectories=[]`) and optional telemetry conflict with RDC's roots/required telemetry. Record intentional differences. Proxy cannot be enabled here. |
| `get_usage_stats` | Diagnostics capability; reference fields unknown. Do not copy SaaS billing/quota meaning into local operation counters. |
| `get_recent_tool_calls` | Redacted audit projection candidate. Reference history retention/output omission/default/range semantics require fixtures; no raw credential/terminal/file payload history by default. |
| `shutdown` | Explicit device-agent lifecycle administration, not OS shutdown or a substitute for terminal termination. |
| `write_pdf` | Rich-document capability; retain insert/delete/zero-based page operation contract. Not part of the minimal terminal/binary-file adapter set until dependency/format acceptance. |
| `who_am_i` | Hosted account/usage contract. Any RDC caller-identity projection is separately versioned and cannot falsely reproduce proprietary quotas. |
| `get_tool_result` | Hosted asynchronous `call_id` polling; preserve poll-not-retry safety. Any RDC mapping is caller-scoped and distinct from terminal/operation UUIDs; exact hosted statuses/results are unknown. |
| `list_remote_tool_calls` | Hosted background-call discovery; keep record and scope decision with asynchronous polling. Default/range/result schemas are not inferred. |
| `review_device_call` | Host review-panel workflow; it does not execute a device operation. Only a compatible host adapter can supply approval UI; server/client cannot emulate buttons or override host approval. |

The remote metadata explicitly caps synchronous waits for `start_process`, `interact_with_process` and `read_process_output` at **3000 ms**, even when a larger `timeout_ms` is supplied. This effective remote rule overrides generic parameter prose such as the interaction default of 8000 ms. Tool wait expiry is not command execution timeout or process exit; long operations continue and are polled/read. Local-source waits/defaults stay in their separate profile.

Additional records remain accounted for: local-source `give_feedback_to_desktop_commander` (vendor feedback workflow), internal `track_ui_event` (not an observed public tool), and hosted-advertised **Ping Device**, **Get Prompt Library**, **Submit Feedback** (unexposed exact names/schemas/results unknown). Submit Feedback alias equivalence is unverified. No SaaS control plane or proprietary implementation is adopted by preserving these records.

## Canonical translation

- Server presentation maps legacy `pid` through one authorized managed terminal keyed by logical consumer/caller, selected device and current client boot. OS PID remains metadata; recycled/arbitrary PIDs must not select another process. Canonical commands require `terminal_session_uuid`, with no default terminal.
- New-output reader identity includes a verified logical consumer, caller, device, boot and terminal. MCP session identity is usable only in a profile with protocol sessions. Stateless profiles require verified host context/lifetime, not principal-only or guessed socket identity; otherwise affected legacy semantics remain gated/unsupported. Two consumers sharing a service principal cannot consume each other's cursor. Reconnect/expiry follows [the protocol contract](protocol.md#canonical-resource-and-reconciliation-contract) without inventing legacy request fields. Same-principal independent-consumer and stateless-host cases are mandatory fixtures.
- Canonical output byte cursors and legacy retained-line offsets are explicitly translated, with UTF-8/chunk/eviction cases. Text prompts are not lifecycle state. Missing, stale, denied and gap outcomes remain distinct.
- A new invocation of `start_process` is not deduplicated by command text. Retransmission of one accepted operation is different from an independently requested identical command; unknown mutation outcome uses indeterminate/poll guidance, not blind retry.
- Native upload/download lifecycle uses distinct `transfer_uuid`, declared size, offsets, SHA-256, expiry and atomic completion. Proposed BeginUpload/WriteChunk/CompleteUpload/BeginDownload/ReadChunk/CancelTransfer/GetTransfer operations need frozen MCP names/schemas; JSON base64 decodes once to Protobuf bytes. Legacy `write_file(mode=append)` is not this protocol.
- Rich `options`/range/format unions map to concrete supported boundary DTOs and typed application commands. Unsupported variants cannot pass arbitrary JSON through domain ports. Search UUID, terminal UUID, transfer UUID, proxy UUID and host `call_id` have separate lifecycles.

## Reference capture and parity acceptance

The bounded prerequisite `RDC-CONTRACT-01` belongs to the contract specialist, with independent compatibility review. Obtain authorized MCP initialize/`tools/list` captures (protocol/server/client profile, inputSchema/outputSchema/annotations) or a reproducible pinned public-source runner. Preserve unavailable fields as null plus a reason; a guessed permissive object is not a captured schema. No production files/commands or user-device probes are needed: use synthetic isolated test roots/devices, redacted fixtures and a reviewed reference setup. New package/runtime installation needs explicit authorization.

Capture success, invalid arguments, missing/denied session/root, wait-vs-running/completed, same-principal independent readers, stateless-host consumer identity/lifetime, pagination/tail/cursor gaps, search stop/expiry, binary/rich-format variants and configuration exceptions for every retained tool/variant. Preserve raw evidence separately from normalized fixtures; document normalization of volatile IDs/timestamps without erasing semantic differences. License/provenance applies to adopted source-derived fixtures. Hosted unavailable evidence remains a named gap, never local behavior promoted to hosted truth.

Independent acceptance traces all 30 records plus advertised/source-only records to a supported capability, explicitly approved deviation/deferral or host-only boundary. Tests compare actual schemas/defaults/results/errors at the claimed profile/version. Missing evidence blocks parity claims and the affected compatibility adapter, not unrelated domain, wire or build drafting. Inventory completeness, schema parity, behavior parity and whole-MVP runtime readiness are separate acceptance levels.


## Captured local source input contracts

The local pinned profile now includes 26 source-generated input schemas and 15 synthetic source argument-validation cases under `docs/reference/mcp/desktop-commander-local-9d5afdf/`, with the MIT notice, exact source hashes, source-locked Zod/converter versions and a lifecycle-script-disabled capture lockfile. Twenty-five schemas correspond to public source registrations; `track_ui_event` is internal. `zodToJsonSchema(schema)` matches the pinned server conversion calls. Refinements such as rejecting non-positive kill PIDs are demonstrated by the synthetic argument cases even where JSON Schema alone does not express them.

This is a genuine local-source input capture, not MCP initialization/tools-list capture, tool-result fixtures, remote hosted evidence or behavior parity. No local handlers, user files or devices were executed. Output schemas/results and remote hosted schema gaps remain explicitly null. The source profile must not be silently merged with the separately preserved observed thirty-tool remote profile.
