# Identity and access

Design requirements; the bootstrap currently provides no authentication or remote access.

The [conceptual model](system-model.md) proposes explicit identities for external principals, device enrollment/credentials, agent incarnations and scoped grants. It does not replace this document's trust boundaries or authorize a new authentication scheme. MCP protocol authorization must be checked against the currently applicable [MCP authorization specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) when implementing.

## Three distinct identities

| Identity | Purpose |
| --- | --- |
| Human/operator | Approve devices, assign access, invoke authorized tools |
| Integrating service | Briareus or another trusted MCP consumer acting within explicitly granted scope |
| Device | Maintain its own authenticated outbound connection and receive authorized commands |

A machine fingerprint, hostname, serial number, or source IP is metadata, never proof of device identity. A user token must not become a permanent device credential. Do not reuse one global secret across all devices.

## External identity provider

Use a configurable OpenID Connect/OAuth provider. Issuer discovery, audience, client identity, scopes, claim mapping, and accepted algorithms are configuration. ZITADEL is the current surrounding infrastructure, not a source-code dependency. No provider-specific role path, domain, client ID, or token issuance machinery belongs in the domain.

Human browser sign-in uses the provider's supported authorization-code flow with PKCE and appropriate request validation. OAuth access tokens authorize the MCP resource; ID tokens are not substitutes for API access tokens. Validate signature/issuer/audience/expiry or introspect opaque tokens as configured, with bounded caching and revocation policy. Never accept a token merely because a provider issued it for another audience.

Follow the applicable MCP authorization specification for discovery and protected-resource behavior when implementing standalone MCP authorization. Do not ship a homemade authorization server. Keep provider login independent of local device authorization decisions.

## Provider administration

Authentication and identity administration have separate contracts. Generic OIDC login and access-token verification do not depend on administrative provider access. User provisioning, when enabled by the operator, goes through application-owned directory/provisioning ports with SCIM 2.0 as the primary standard adapter. ZITADEL implements this interface. Provider-specific adapters cover verified unsupported operations such as project-role administration, rather than replacing standard SCIM operations. [Selected clients and limitations](stack.md#external-identity-and-user-administration) describe capability discovery and extensions. A provider SDK is confined to its adapter; its identifiers, models, roles, and credential helpers must not become the application's domain.

The external provider owns login credentials, MFA, and account lifecycle. Store only external subject references, necessary cached profile metadata, and application-specific per-device/access bindings locally; key subjects by issuer and subject together. Do not build a duplicate password/user directory in SQLite. Provider grants may inform explicit device-scoped access policy; local bindings describe Remote Device Commander resources rather than copying the provider's identity system.

Administrative service credentials are optional, scoped to the configured tenant/project/realm and requested capabilities, and separate from runtime login/token verification. Do not acquire admin access through a human password, automatically create provider users on sign-in, or run global provisioning at every service startup. Operator-approved administrative actions must be authorized and audited; administrative APIs are not arbitrary default MCP tools. An unsupported provisioning operation returns a clear capability error without disabling OIDC authentication or silently switching providers. No new authorization-server deployment is required by adding a client adapter.

## Standalone mode

The external provider authenticates callers. The server maps validated identities to explicit per-device permissions and allowed capabilities. Unassigned callers receive an access-denied result without leaking inaccessible device identities. List operations must not leak inaccessible devices. Enrollment and access administration require separate administrative permission.

## Shared management sessions and client-controlled proxy

`AccessSession` is only a shared management context for one device, not
another user/role/grant system. Several authenticated agents can reference
resources in it when each already has ordinary **device access**. Caller
identity remains verified at the RDC server. A session UUID does not grant
access by itself.

**HTTP proxy is disabled by default.** The *device operator* explicitly
enables it when launching the RDC client (proposed future CLI flag
`--enable-http-proxy`). The authenticated client then advertises
`http_proxy: true` on its live connection. If the flag is absent, the
server treats this capability as unavailable and rejects proxy requests.
The client also refuses to perform proxy I/O when its local startup flag is
off, even if the server attempts a request. A restart without the flag
revokes the capability. The server cannot enable it remotely and no
persisted proxy setting overrides the client.

**Do not create separate proxy permissions, endpoint approval records or
role hierarchies for MVP.** Existing caller authentication and device-level
access remain mandatory on the server for HTTP proxy calls; a published
URL or proxy ID is never authentication.

For safety, the minimal enabled proxy targets literal loopback
(`127.0.0.1`/`::1`) and an explicitly selected port, not arbitrary LAN
or Internet URLs. All device-local loopback HTTP services may then be
reachable to already-authorized RDC callers, including potentially
sensitive local administrative APIs. This is an explicit consequence of
the on/off switch, and the operator must trust those callers. Reject
external redirects and unapproved addressing, enforce resource bounds,
and never forward RDC bearer credentials to a local MCP service as if
they were issued for that service. See [simple proxy design](http-proxy.md).

## Briareus integration mode

Briareus authenticates its users and enforces its node-level policy. The Remote Device Commander server authenticates Briareus as a technical/service identity and limits it to granted devices and operations. Users do not perform a second login to this service in that mode.

Integration trust must be configured explicitly, not inferred from a private network or an absent token. Treat forwarded user identifiers as audit context only unless a verifiable delegation mechanism has been designed. Do not blindly forward end-user access tokens to a resource with a different audience. Token exchange is an optional later design decision, not a bootstrap dependency.

## Enrollment and revocation

On first enrollment the client generates a device UUID and key pair, stores private material with restrictive OS permissions, and requests enrollment with its public identity and minimal descriptive metadata. An authenticated operator approves the device. Any pairing code/token must be short-lived, single-use, bound to the enrollment, and resistant to guessing/replay.

After approval, device authentication uses a scoped credential bound to its key. The exact key algorithm, challenge/signature or certificate mechanism, credential lifetime, rotation, and renewal handshake must be specified before implementation. Do not improvise an unreviewed cryptographic protocol in a transport adapter. Devices authenticate the configured server through TLS verification; no insecure verification fallback.

Revocation blocks new connections and further commands on existing connections within a documented bounded interval. Reinstallation/rekeying requires an explicit recovery/enrollment path; hardware fingerprints do not silently recover trust.

## OS and capability boundaries

Run clients with the least OS privilege needed. Terminal access can exercise those privileges and is not a sandbox. File-root restrictions alone cannot confine a user who can run arbitrary shell commands; stronger isolation requires OS policy/containers or separate credentials.

Terminal and files are core capabilities. HTTP proxy belongs to the product MVP but is **off unless the device client starts with its explicit proxy flag**. Even when the binary supports the feature, the server must use the currently negotiated `http_proxy` capability rather than assuming it is enabled. No remote request can activate it. Later screenshot, input, and clipboard capabilities require both compiled support and explicit operator enablement at launch. Report enabled capabilities during negotiation and authorize every invocation. No implicit enablement based on desktop detection.

## Configuration and audit

Public addresses, transport choice, claim mappings, limits, and device labels are ordinary application/runtime configuration. Secret stores contain credentials and key material only. Never put passwords, tokens, private keys, or production domains into examples or source-controlled defaults.

Audit enrollment, approval/revocation, caller/device/operation identity, permission denials, and command lifecycle. Terminal output, command arguments, clipboard data, and transferred content may contain secrets: omit them by default and make any diagnostic capture explicit and bounded. Expose stable error codes and localizable presentations without leaking credentials.
