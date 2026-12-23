# MCP scope and historical reference evidence

## Owner decision: console-first (2026-12-05)

RDC is an independent remote-access connector, not a clone of Remote Desktop Commander. The owner explicitly rejected expanding the MCP tool list to reproduce operations already available through a remote shell. Keep the tool inventory small to avoid loading unnecessary tool schemas into agent context.

The supported native profile is `rdc-native-v1`:

| Family | Tool names |
| --- | --- |
| Authorized device inventory | `list_devices` |
| Managed terminal sessions | `create_terminal`, `interact_with_process`, `read_process_output`, `list_sessions`, `force_terminate` |
| Binary transport | `upload_file`, `download_file` |
| Explicitly enabled loopback HTTP/MCP | `proxy_open`, `proxy_request`, `proxy_close` |
| Read-only agent guidance | `read_skill_first`, `get_help` |
| Account-scoped diagnostics | `get_usage_stats` |

Use explicit `device_id` and terminal `sid` as specified in [protocol](protocol.md); no automatic default-device selection, PID aliases, or legacy adapter. Exact discoverable schemas come from the server's registered typed MCP handlers. The tool-discovery regression asserts the exact fourteen-tool inventory. The developer guide ships in the server. Enabled account preferences are loaded on each guidance request, followed by matching tool preferences. They do not authorize actions or change schemas.

File reads/writes/edits, directory operations, file/content search (`rg`, `find`, platform equivalents), system process inspection/termination, and package/system administration belong to the shell under the existing device authorization and OS permissions. Do not add duplicate tools, client-side search engines, arbitrary remote configuration, format-specific document/PDF/spreadsheet transformations, or OS/agent shutdown methods. Local configuration and lifecycle CLI remain operator-controlled. Managed terminal termination is not arbitrary PID termination.

RDC does not need vendor usage quotas/billing, shared prompt libraries, feedback, review-panel emulation, account identity aliases, or legacy background-call polling. Account activity already provides redacted history in the cabinet. Do not create a second raw tool-call history. Further MCP methods require a concrete use case that cannot be adequately served by existing transport/terminal operations and a new explicit owner decision.

Unimplemented wire declarations are not advertised capabilities, and retaining versioned field numbers does not require implementing them. Keep current transport, security, independent reader/cursor, bounded execution, integrity, reconciliation and authorization contracts intact.

## Agent guidance

The MCP server advertises the starting instruction in `initialize.result.instructions`.
The [developer guide](../services/server/src/adapters/src/guidance.md) ships with
the server. Both guidance tools require authentication and work without an online
device. They never start a terminal, install software or change account settings.

| User request | MCP tool | Arguments |
| --- | --- | --- |
| First use or help installing the client | `read_skill_first` | `{}` |
| Refresh the guide and list tool names | `get_help` | `{}` |
| Check a specific tool before calling it | `get_help` | `{"tool":"create_terminal"}` |

For setup and removal, use the [Windows and Linux client guide](installation.md).
Use the selected server's **Devices → Add device** command. Confirm the OS, server
and whether access should persist. Stable and Nightly are independent of Portable
and Install. Verify the device in the cabinet before approval. After pairing, call
`list_devices` and check its ID, `online`, `control_enabled` and terminal capability.

If `online: true` and `control_enabled: false`, the device is connected
with agent access blocked. Relay `control_message` to the user. Device
tools return `CONTROL_DISABLED`. Ask the user to select **Devices → Enable
agent control** on that device, then refresh the list. Do not retry commands,
restart the client or suggest pairing again.

### Request and response

Example request after MCP initialization:

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_help","arguments":{"tool":"create_terminal"}}}
```

Check for a JSON-RPC error and `result.isError` first. On success, parse
`result.content[0].text` as JSON. This abbreviated example omits the full tool
schema, guide text and other tool names.

```json
{
  "guide": "…",
  "tools": ["get_help", "list_devices", "read_skill_first", "create_terminal"],
  "tool": {"name": "create_terminal", "inputSchema": {"type": "object"}},
  "guidance": {
    "source": "user",
    "policy": "…",
    "layers": [
      {"tool": "", "text": "Answer in Russian.", "enabled": true},
      {"tool": "create_terminal", "text": "Explain long-running commands first.", "enabled": true}
    ]
  }
}
```

The `tool` field is null without a selector. With a selector, use the actual
returned `tool.inputSchema` for required fields and types. Use the exact name from
`tools/list`. An unknown tool returns `INVALID_ARGUMENT`. If loading stored
preferences fails, the tool returns `UNAVAILABLE`. Retry the read later.
A missing or invalid login requires authentication before the tool can run.

### Account settings and verification

In **Agent instructions**, the developer guide is read-only. Add personal
preferences for **All tools** or one named tool. Save before requesting help
again. Only enabled entries appear, first account-wide and then tool-specific,
in saved order within each scope. An empty list is valid. These are advisory
and cannot authorize work. Do not enter credentials or private keys.
See the [cabinet API](http-api.md#agent-guidance) for limits and conflicting edits.

After deploying the server and cabinet, refresh the MCP client's tool catalog.
Confirm both guidance tools appear in `tools/list`. Save a harmless test preference
for one tool, verify it appears only in that tool's help under the same account,
then remove the test entry. A client showing only the previous 12 tools may still
be connected to an older server or have cached the previous catalog.

## Diagnostics

`get_usage_stats` is one read-only, server-local query. Optional `device_id` filters only the authenticated caller's own retained history (issuer + subject), including their historical activity; it neither grants device access nor reveals other accounts or actual device existence. Omitting it summarizes that account across devices. The query requires no online device and has a two-second persistence deadline.

The response has overall and per-tool totals, successful/error response counts, integer mean and maximum server-side response duration in milliseconds, first/last recorded Unix milliseconds, retention limit and explicit sample scope. Empty samples have zero counts and null latency/time bounds. Invalid selectors return INVALID_ARGUMENT; unavailable history returns UNAVAILABLE rather than invented zeroes. Counts cover only retained completed operation records, at most 1000 per account and 10000 globally, not lifetime usage, OS exit status, rejected authentication, in-flight work, or complete forensic/audit records. Lifecycle audit events and statistics queries are excluded from the sample; statistics queries themselves remain visible in aggregate OTLP telemetry. No command, output, file contents, credentials or other account identifiers are returned. Existing SQLite retention, cabinet history and SigNoz remain the only underlying stores/observability paths.

## Historical reference profiles (not an implementation backlog)

The [reference registry](reference/mcp/registry.json) preserves original research and evidence; it does not prescribe additional tools or require capturing proprietary service behavior. The superseded parity proposal and complete 30-tool disposition table remain in Git history at [03a7cac](https://github.com/KobaProduction/remote-device-commander/blob/03a7cac5cbc37e6c9731fb9674b8bbd62a28ad31/docs/mcp-compatibility.md).

| Profile | Historical evidence |
| --- | --- |
| `remote-observed-2026-11-11` | [30 observed names, descriptions and TypeScript declarations](reference/mcp/remote-observed-2026-11-11/tool-metadata.json); authoritative JSONSchema, server build and runtime results were not captured. |
| `desktop-commander-local-9d5afdf` | [Pinned public MIT source](https://github.com/wonderwhy-er/DesktopCommanderMCP/tree/9d5afdf5da6bdee4d4c52caf9a78128235a1b0d4), 26 source-generated input schemas (25 public registrations and one internal), 15 synthetic argument-validation cases, source hashes and lockfile. No handler/runtime acceptance, no vendored implementation. Preserve MIT notice. |
| `hosted-docs-13f3aad` | [Pinned documentation/manifests](https://github.com/desktop-commander/remote-desktop-commander/tree/13f3aad116bcca609cea5714ba1bcba513fc433b); proprietary hosted implementation, advertised extras with unknown exact contracts. |

Do not merge these evidence profiles or claim drop-in schema/behavior parity. The old RDC-CONTRACT-01 exhaustive reference capture is withdrawn as an implementation prerequisite. Acceptance now covers the exact native surface, not 30 reference tools. Any future reference adapter is a separate owner-approved task.
