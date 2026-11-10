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

## Shared management sessions and HTTP reverse-proxy trust

A server-owned `AccessSession` can be shared by several **independently
authenticated** MCP consumers/AI agents for a single device. Each request
re-evaluates its actual caller's direct-device `AccessGrant`, session
participation and action scope. The access-session UUID is a resource locator,
**not** proof of identity, a group grant or a reusable bearer credential.
Per-caller actions remain attributable in audit.

HTTP reverse proxy is a separately granted `http_proxy` capability. The
RDC gateway must authenticate every external HTTP/MCP request, bind it to
the scoped `proxy_session_uuid`, and verify a pre-registered device-local
`HttpEndpoint` before forwarding. No arbitrary URL, network scan,
unapproved origin or unauthenticated public proxy route is permitted;
destination resolution and redirects need SSRF/rebinding controls. **Do
not forward a token issued to RDC to a local MCP server**; downstream
OAuth/credentials require an independently valid audience or an approved
delegation design. Policy changes revoke new access and bound in-flight
stream cancellation. See [HTTP proxy requirements](http-proxy.md).

## Briareus integration mode

Briareus authenticates its users and enforces its node-level policy. The Remote Device Commander server authenticates Briareus as a technical/service identity and limits it to granted devices and operations. Users do not perform a second login to this service in that mode.

Integration trust must be configured explicitly, not inferred from a private network or an absent token. Treat forwarded user identifiers as audit context only unless a verifiable delegation mechanism has been designed. Do not blindly forward end-user access tokens to a resource with a different audience. Token exchange is an optional later design decision, not a bootstrap dependency.

## Enrollment and revocation

On first enrollment the client generates a device UUID and key pair, stores private material with restrictive OS permissions, and requests enrollment with its public identity and minimal descriptive metadata. An authenticated operator approves the device. Any pairing code/token must be short-lived, single-use, bound to the enrollment, and resistant to guessing/replay.

After approval, device authentication uses a scoped credential bound to its key. The exact key algorithm, challenge/signature or certificate mechanism, credential lifetime, rotation, and renewal handshake must be specified before implementation. Do not improvise an unreviewed cryptographic protocol in a transport adapter. Devices authenticate the configured server through TLS verification; no insecure verification fallback.

Revocation blocks new connections and further commands on existing connections within a documented bounded interval. Reinstallation/rekeying requires an explicit recovery/enrollment path; hardware fingerprints do not silently recover trust.

## OS and capability boundaries

Run clients with the least OS privilege needed. Terminal access can exercise those privileges and is not a sandbox. File-root restrictions alone cannot confine a user who can run arbitrary shell commands; stronger isolation requires OS policy/containers or separate credentials.

The proposed MVP capability set contains terminal/files/HTTP proxy, with each capability compiled and explicitly enabled according to the target profile. A constrained device may advertise no HTTP proxy if the build lacks it; the product-level proxy capability is still part of MVP requirements. Later screenshot, input, and clipboard capabilities require both compiled support and explicit operator enablement at launch. Report enabled capabilities during negotiation and authorize every invocation. No implicit enablement based on desktop detection.

## Configuration and audit

Public addresses, transport choice, claim mappings, limits, and device labels are ordinary application/runtime configuration. Secret stores contain credentials and key material only. Never put passwords, tokens, private keys, or production domains into examples or source-controlled defaults.

Audit enrollment, approval/revocation, caller/device/operation identity, permission denials, and command lifecycle. Terminal output, command arguments, clipboard data, and transferred content may contain secrets: omit them by default and make any diagnostic capture explicit and bounded. Expose stable error codes and localizable presentations without leaking credentials.
