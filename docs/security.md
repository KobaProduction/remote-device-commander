# Identity and access

The security boundary separates autonomous derived local API authentication, verified human browser/public MCP identity, explicit per-device grants and device-bound P-256 WSS authentication. Browser login uses server-held OIDC/BFF sessions with PKCE/nonce/state. Public MCP OAuth never falls back to the local technical principal. This document owns trust and authorization requirements; see Issue #10 for scoped runtime evidence and Issue #9 for independent acceptance. Never treat the local API credential as an OAuth-issued access token.

The [conceptual model](system-model.md) proposes explicit identities for external principals, device enrollment/credentials, agent incarnations and scoped grants. It does not replace this document's trust boundaries or authorize a new authentication scheme. MCP protocol authorization must be checked against the currently applicable [MCP authorization specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) when implementing.

## Three distinct identities

| Identity | Purpose |
| --- | --- |
| Human/operator | Approve devices, assign access, invoke authorized tools |
| Autonomous local API | Privileged local operator using a derived Bearer token and explicit device grants; external service integration is deferred |
| Device | Maintain its own authenticated outbound connection and receive authorized commands |

A machine fingerprint, hostname, serial number, or source IP is metadata, never proof of device identity. A user token must not become a permanent device credential. Do not reuse one global secret across all devices.

## External identity provider

Use a configurable OpenID Connect/OAuth provider. The exact issuer and registered client ID are deployment inputs; independent audience or tenant IDs belong there only when required. Scopes, claim mapping, and accepted algorithms are reviewed application/provider-adapter policy, not default environment variables. ZITADEL is the current surrounding infrastructure, not a source-code dependency. No provider-specific role path, domain, client ID, or token issuance machinery belongs in the domain.

Human browser sign-in uses the provider's supported authorization-code flow with PKCE and appropriate request validation. OAuth access tokens authorize the MCP resource; ID tokens are not substitutes for API access tokens. Validate signature/issuer/audience/expiry or introspect opaque tokens as configured, with bounded caching and revocation policy. Never accept a token merely because a provider issued it for another audience.

Follow the applicable MCP authorization specification for discovery and protected-resource behavior when implementing standalone MCP authorization. Do not ship a homemade authorization server. Keep provider login independent of local device authorization decisions.

## Public MCP authorization

The source-level OAuth resource adapter follows the direct external-provider
pattern used by Briareus, without a Briareus runtime dependency. Its ZITADEL
profile supports RS256 JWT verification and authenticated RFC 7662 introspection
of opaque or JWT access tokens. Use the same verified issuer/subject for authorized public MCP operations as for the cabinet; exact deployed acceptance is tracked in Issue #10.

Preserve the existing public browser registration and use Authorization
Code + PKCE S256 (and refresh when supported), with the connecting host's
exact registered callback. The browser continues to use `OIDC_ISSUER_URL`
and `OIDC_CLIENT_ID`. The dedicated API application's exported ZITADEL
key JSON is provided only to the server through
`MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL` (protected Shared reference). Its application
type, client ID, key ID, app ID and RSA private key must be valid; the client
ID must be distinct from the browser client and target project. The explicit
project-audience profile requires this key and fails startup without it.
Without both project audience and machine key, retain the signed-user-JWT
profile for deployments with the exact public-client audience. There is no
separate mode variable and no fallback to local JWT verification when
introspection rejects a token or fails.

ZITADEL includes the issuing client's project ID and all its application
client IDs in the token audience. Dynamic registrations are placed in a
separate DCR project, so that audience alone is not sufficient. For the DCR
profile set `OIDC_AUDIENCE` to the explicitly authorized target project ID.
RDC derives the reserved `urn:zitadel:iam:org:project:id:<project-id>:aud`
scope and includes it in protected-resource metadata and both Bearer challenges,
alongside the standard `openid profile email offline_access` scopes used by the
ChatGPT OAuth host and the working Briareus integration. Profile and email
are not RDC identity or authorization keys; no Briareus node-role scope is
requested. The verifier requires that exact target project ID in the token
audience, not the DCR project ID. With no independent project ID configured, retain
the prior exact public-client audience policy for same-project preregistration.
The project ID is a non-secret resource identifier, not a credential or
scope-list override. Only the connecting host manages its MCP client ID.
For ChatGPT, leave the OAuth client ID and secret empty and use DCR. If the
connector retains outdated scopes after metadata changes, recreate its
definition and verify the actual provider authorization scopes and audience.
A renewed login alone did not refresh the original connector's scope set
during hosted acceptance.
RDC and Briareus must have separate ZITADEL projects and separate confidential
API applications; using another application's project ID or verifier credentials
is invalid deployment configuration. Dynamic ChatGPT clients may remain in
ZITADEL's dedicated DCR project. The issuer and central login service remain
shared infrastructure. Device grants remain the RDC authorization boundary.
No provider-admin or provisioning token is required. See [ZITADEL audience scopes](https://zitadel.com/docs/support/troubleshooting#invalid-audience)
and [dynamic registration limitations](https://zitadel.com/docs/guides/integrate/dynamic-client-registration).

The public `/mcp` resource advertises RFC 9728 metadata at
`/.well-known/oauth-protected-resource/mcp` and returns a Bearer challenge
pointing to it. An invalid Bearer token receives HTTP 401 with
`error="invalid_token"`; an absent credential receives the discovery challenge
without that error. Rejection logs record only a fixed verification failure
category, never token values, claims, identities or raw provider errors. A
successful token exchange does not establish access-token compatibility.
The issuer, not RDC, owns authorization, token issuance and refresh. Metadata
and MCP use the same validated public origin; arbitrary Host/Origin headers
cannot select another authority. Both verification paths require the exact
issuer, the exact configured resource audience (target project ID or
existing RDC client ID), lifetime and access-token claims. The authorized party must be a nonempty audience member; when both
`azp` and `client_id` exist they must agree. Access-token-specific `jti` and
`nbf` are required. ID-token substitution and actor delegation are rejected.
Introspection uses the issuer's discovered same-origin HTTPS endpoint, a
bounded response and `private_key_jwt` client authentication. The server
signs a fresh RS256 assertion per provider request, with the key's `kid`,
the machine client ID as issuer and subject, the configured ZITADEL issuer
URL as assertion audience, a 60-second lifetime and a unique JWT ID. The
assertion is sent as the RFC 7523 form credential; the private key is never
transmitted. This is separate from the user access token and its audience.
See [ZITADEL's JWT introspection contract](https://zitadel.com/docs/guides/integrate/token-introspection/private-key-jwt).
Introspection requires
`active=true`, Bearer token type and a valid `client_id`; ZITADEL's legitimate
introspection `auth_time` and `amr` fields are not mistaken for ID tokens.
Only successful verified principals are cached, keyed by SHA-256 token digest,
at most 256 entries for at most 30 seconds and never beyond token expiry.
Endpoint discovery is cached for five minutes. Provider failure without a
current verified result returns 503; inactive or invalid tokens return 401.
No raw token, refresh token or claim payload is retained by this cache.
JWT revocation is bounded by token expiry; introspection revocation by the
30-second cache or earlier expiry. Local device-grant revocation is still
checked by the existing application policy.
Device authorization uses the verified issuer and subject, with no new role
system. A configured public MCP route never falls back to the derived technical
identity; the standalone local MCP credential remains available only without
a configured public OIDC/origin boundary.

## Provider administration

Authentication and identity administration have separate contracts. Generic OIDC login and access-token verification do not depend on administrative provider access. User provisioning, when enabled by the operator, goes through application-owned directory/provisioning ports with SCIM 2.0 as the primary standard adapter. ZITADEL implements this interface. Provider-specific adapters cover verified unsupported operations such as project-role administration, rather than replacing standard SCIM operations. [Selected clients and limitations](stack.md#external-identity-and-user-administration) describe capability discovery and extensions. A provider SDK is confined to its adapter; its identifiers, models, roles, and credential helpers must not become the application's domain.

RDC follows the [Services Deployment OIDC contract](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/services-deployment/oidc-variables.md) for public OIDC
issuer/client configuration: Coolify supplies `OIDC_ISSUER_URL` and
`OIDC_CLIENT_ID` to the server, while `SERVICE_URL_SERVER` supplies the
managed, validated public origin used to derive its own callback. The public
PKCE client requests only `openid`, discovers provider endpoints and requests
`prompt=select_account` on every explicit sign-in. Local logout clears the BFF
session without terminating shared provider sessions. Switching accounts first
requires successful Origin/CSRF-protected logout, then starts a fresh browser-bound
OIDC transaction; the provider owns account selection. No global provider logout
or MCP connection switch is performed. No
provider-specific administrative credential is needed by the Rust BFF for
browser sign-in. The ID token must contain the exact registered client ID in
`aud`. The BFF explicitly trusts auxiliary audience labels assigned by its
configured issuer only for the ID token returned over the server-side HTTPS
code exchange, and requires an exact matching `azp` when more than one
audience is present. A present `azp` must always match, even for a single
audience. Issuer, signature, lifetime, nonce, and optional access-token hash
remain mandatory checks; extra audiences confer no application/device grant.
This is not a generic JWT resource-server acceptance rule. Callback failures
return to a fixed same-origin console route with a bounded error category;
no provider error body, token, code, cookie or state is logged or rendered. User and project-role provisioning is a separately authorized
administrative concern: Briareus' existing `OIDC_PROVISIONING_TOKEN` must not
be reused by RDC without explicit authorization. Neither browser login nor
RDC startup creates projects, users, roles or device grants.

The external provider owns login credentials, MFA, and account lifecycle. Store only external subject references, necessary cached profile metadata, and application-specific per-device/access bindings locally; key subjects by issuer and subject together. Do not build a duplicate password/user directory in SQLite. Provider grants may inform explicit device-scoped access policy; local bindings describe Remote Device Commander resources rather than copying the provider's identity system.

Administrative service credentials are optional, scoped to the configured tenant/project/realm and requested capabilities, and separate from runtime login/token verification. Do not acquire admin access through a human password, automatically create provider users on sign-in, or run global provisioning at every service startup. Operator-approved administrative actions must be authorized and audited; administrative APIs are not arbitrary default MCP tools. An unsupported provisioning operation returns a clear capability error without disabling OIDC authentication or silently switching providers. No new authorization-server deployment is required by adding a client adapter.

## One protected root, separated cryptographic uses

The autonomous MVP requires exactly one application secret,
`RDC_ENCRYPTION_KEY`: 32 random bytes encoded as 64 hex characters. The
server derives distinct subkeys using HKDF-SHA256. An AES-256-GCM subkey
encrypts each device's descriptive label and architecture in versioned
ciphertext columns, with fresh nonces and associated data binding the row
UUID and field. A different, independently derived local API credential
authorizes explicitly granted per-device HTTP/MCP operations. The master
encryption key **must never be presented as a Bearer token**, passed to
the client or browser, or included in logs.

The server CLI prints the derived credential only when an operator runs
`rdc-server local-api-token` in a privileged local context. This
is **not** Briareus integration, nor an OIDC identity. The fixed
autonomous principal is `rdc-local/api`, and it receives no device access
without explicit `grant-access`. External OIDC has its own identity boundary and does not share this root key.

Encryption is **field-level**, not full SQLite/PostgreSQL encryption.
Device UUIDs, public-key fingerprints, approval state, ACL grants and
audit facts remain plaintext to preserve their authorized lookup and
reconciliation semantics. The initial migration creates encrypted metadata columns directly. A persistent registry exists; all later migrations and recovery must preserve its identities, encrypted data and grants. Do not assume an empty database or an automatic plaintext-to-ciphertext upgrade path.
Loss of `RDC_ENCRYPTION_KEY` makes the ciphertext unreadable; switching
the value is not key rotation. Rotation requires a reviewed, data-preserving
migration and backup recovery test. An attacker with server-process access
to the root key can still decrypt data; the security guarantee applies to
a database-only compromise without that key.

## Standalone mode

The autonomous standalone mode authenticates local HTTP/MCP callers using the separate credential derived from `RDC_ENCRYPTION_KEY`, and maps the fixed `rdc-local/api` principal to explicit per-device grants. This MCP credential is not mounted as a fallback on the configured public OAuth resource. Unassigned callers receive an access-denied result without leaking inaccessible device identities. List operations must not leak inaccessible devices. Privileged operator enrollment and global administration remain separate from normal browser-confirmed self-service pairing and account unlink/relink. Standalone local API access and verified browser/public MCP principals retain separate authentication boundaries.

## Shared management sessions and client-controlled proxy

`AccessSession` is only a shared management context for one device, not
another user/role/grant system. Several authenticated agents can reference
resources in it when each already has ordinary **device access**. Caller
identity remains verified at the RDC server. A session UUID does not grant
access by itself.

**HTTP proxy is disabled by default.** The *device operator* explicitly
enables it when launching the RDC client with `--enable-http-proxy`
(WSS transport and compiled HTTP proxy support required). The authenticated client then advertises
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

**Gateway identity and local-service credentials are distinct.** RDC authenticates
the external user/agent via its existing server identity boundary and checks
the same per-device grant before touching local services. The implemented
autonomous local-API Bearer interface can accept a separate per-request upstream Basic or
Bearer credential, but must not automatically forward its own Bearer token.
The browser BFF uses the same device authorization boundary; public MCP OAuth independently resolves a verified human principal.
Downstream OAuth must use a separately validated resource/audience, user
delegation or service identity and explicit consent where applicable. Never
use an upstream refresh token, raw password, ID token or provider management
credential as an RDC authorization shortcut. Named downstream secret references, token rotation and downstream OAuth consent/exchange require separate scope and acceptance; they are not supplied by the existing per-request credential mechanism.

Both independent WSS connections use server-generated 32-byte challenges and the **same enrolled P-256 device key**. Each socket must verify a signature over the versioned, domain- and purpose-separated challenge plus the device UUID against the approved registry SPKI fingerprint, before processing its control or data Hello. The lazy auxiliary connection is never a new identity or authority: it additionally binds to the current control route fence and a short-lived, one-use server demand nonce. Missing/incorrect keys, signatures, expired/replayed nonces, revoked registrations, replaced generations and cross-device attachments fail closed; control loss or revocation invalidates the auxiliary. Coolify verifies the public HTTPS origin; the client must verify Coolify's certificate. Only the client initiates the socket. A remote command to wake or drain the auxiliary connection **must not** enable HTTP proxy when the local startup switch is off. See [auxiliary channel identity and lifetime](data-channel.md#identity-admission-and-binding).

For safety, the minimal enabled proxy targets literal loopback
(`127.0.0.1`/`::1`) and an explicitly selected port, not arbitrary LAN
or Internet URLs. All device-local loopback HTTP services may then be
reachable to already-authorized RDC callers, including potentially
sensitive local administrative APIs. This is an explicit consequence of
the on/off switch, and the operator must trust those callers. Reject
external redirects and unapproved addressing, enforce resource bounds,
and never forward RDC bearer credentials to a local MCP service as if
they were issued for that service. See [simple proxy design](http-proxy.md).

## Future Briareus integration (not part of the autonomous MVP)

No Briareus caller or shared Briareus credential is required, configured or accepted by the autonomous MVP. A future explicit integration may authenticate an independently scoped external service identity and check its device grants; that work must not reuse `RDC_ENCRYPTION_KEY` or the local API token as an integration secret.

Integration trust must be configured explicitly, not inferred from a private network or an absent token. Treat forwarded user identifiers as audit context only unless a verifiable delegation mechanism has been designed. Do not blindly forward end-user access tokens to a resource with a different audience. Token exchange is an optional later design decision, not a bootstrap dependency.

## Enrollment and revocation

On first enrollment the client generates a device UUID and key pair, stores private material with restrictive OS permissions, and requests enrollment with its public identity and minimal descriptive metadata. Self-service pairing uses a separate `/device/v1/pair` WSS socket, fresh purpose-separated P-256 proof, and a verified CSR with the same key. No command route exists before approval. A random transaction UUID identifies the browser preview; an independent 40-bit code is delivered only on the proved device socket, kept as a digest server-side, and never included in an HTTP query or preview.
The private confirmation link carries this code only in `#confirm=`; the
local console also displays it for manual entry. Treat either credential as
a bearer secret until consumed or expired. Manual lookup is a browser-session
and Origin/CSRF-protected POST, with a global 128-attempt/60-second budget and
collision-free live codes in the existing bounded pairing store. It returns
only a transaction locator, does not reserve the device or grant access,
and uses the same explicit confirmation endpoint and attempt limit. The browser strips the fragment and may hold the
credential in tab-local session storage with a ten-minute validity limit across the
existing sign-in redirect. It removes the stored credential on the authenticated
preview, cancellation, account exit or invalid handoff; no localStorage or Pinia
persistence. Confirmation still requires an explicit user action and the existing
authenticated POST with CSRF. Do not send the link to logs or telemetry. Pending requests expire after ten minutes, have at most five incorrect code attempts, and are limited to 32 simultaneous pairing sockets and one pending transaction per device. The browser confirms through its authenticated same-origin session and CSRF boundary. The registry approval and initial grant are atomic. Pairing is disabled without a configured browser identity provider; pre-approved devices retain their existing key-based route.

At most one active grant per device is allowed, enforced by the M0006 partial unique index on active access_grant rows and serialized binding transactions. An existing ambiguous database fails migration without selecting an account; resolve such grants explicitly before deployment. Self-unlink releases the device by deactivating the caller's grant and recording the existing release marker. Fresh explicit `--pair` with the same proved key can bind a released permanent device to any authenticated account, consuming release markers and issuing a new grant incarnation atomically. Occupied devices reject explicit pairing; concurrent confirmations/administrative grants cannot create two active bindings. There is no permanent owner or automatic reassignment during reconnect. Administrative access withdrawal is not self-unlink; global revocation and suspension still deny pairing. Historic grants do not confer recovery priority. Multiple agents sharing the currently granted verified principal remain supported. Private keys, provider tokens and pairing credentials must not be sent to telemetry.

After approval, WSS authenticates the registered P-256 public key with an independent per-socket ECDSA-SHA256 signature over a cryptographically random nonce and device UUID. Control/data purposes cannot reuse proofs; no X.509 client certificate or separate RDC server certificate is required for WSS. An established route has a bounded 24-hour proof lifetime, with ongoing registry/revocation checks. The device authenticates Coolify's HTTPS origin through verified TLS; no insecure fallback is permitted. The bounded proof scheme requires independent security review and key-rotation recovery design; see Issue #10 for actual ingress/device evidence and Issue #9 for independent acceptance.

Revocation blocks new connections and further commands on existing connections within a documented bounded interval. Reinstallation/rekeying requires an explicit recovery/enrollment path; hardware fingerprints do not silently recover trust.

The existing privileged local operator CLI also supports reversible administrative
suspension: `suspend-device` changes Approved to Suspended and
`resume-device` changes Suspended to Approved. Permanent revoke is allowed
from either of these states and cannot be undone by resume or pairing.
Suspension preserves the key, CSR and all account grants. The persisted
registration revision advances for each decision, with a matching audit
event in the same transaction. The old route retains its original revision;
dispatch, projections and control/data frame handling consult the current
approved registration and reject mismatched revisions, including rapid
suspend/resume by another process. A resumed device must authenticate a new
route. Idle control/data channels also revalidate on their existing periodic
checks. Registry errors fail closed. These checks do not make persistence
and network/OS effects one atomic operation, or guarantee rollback/termination
of actions already executed. No new browser administrator or ordinary
AccessGrant authority is granted by this change. Independent review and applicable target-specific acceptance remain separate gates. Do not mix prior server/CLI
versions with registrations that have undergone suspension/resume; older
decoders do not understand the new state or higher revision values.

For ordinary account-grant removal, the server rechecks current access
before terminal dispatch and before returning terminal query/output results.
If access cannot be confirmed after a mutation was dispatched, report
`OUTCOME_INDETERMINATE` without disclosing the terminal result. Do not retry
automatically: an already executed OS action cannot be rolled back by
revocation. Shared managed terminal resources remain available to other
authorized callers. File transfers recheck before data admission, while
waiting for transfer progress, and before returning results or completing
upload publication; loss of access after publication is indeterminate.
HTTP proxy readers revalidate even while waiting for the first response
head, and before delivering response events; observed revocation cancels
the affected stream rather than the shared socket. Migration M0003 adds a
persisted opaque grant incarnation without altering active grants or recovery
markers. Historical grants start with the nil incarnation; creation, explicit
administrative grant/revoke, self-unlink (including bulk) and relink assign a
fresh value in the same transaction. An admitted operation compares its
captured incarnation within the exact issuer/subject/device scope, so a
rapid unlink and regrant cannot validate an old result or keep an observed
old transfer/HTTP stream authorized. New explicitly admitted requests can
use the new grant. Old servers or administrative writers that do not rotate
the incarnation must not write the migrated registry concurrently. This is
not an atomic grant-to-OS-dispatch fence: checks and device effects remain
separate, data already delivered cannot be recalled, and already-running
OS actions are not rolled back. Shared terminal processes are not killed
on account unlink.

## OS and capability boundaries

The operator chooses the privileges of a portable/client launch. Installed Linux systemd/OpenRC services run as root by owner decision, without an additional NoNewPrivileges restriction, and select `/` as the file-transfer root. Only approve such a device for accounts trusted with host administration. Terminal access exercises the launching process's OS privileges and is not a sandbox. File-root restrictions alone cannot confine a user who can run arbitrary shell commands; stronger isolation requires OS policy/containers or separate credentials.

Terminal and files are core capabilities. HTTP proxy belongs to the product MVP but is **off unless the device client starts with its explicit proxy flag**. Even when the binary supports the feature, the server must use the currently negotiated `http_proxy` capability rather than assuming it is enabled. No remote request can activate it. Later screenshot, input, and clipboard capabilities require both compiled support and explicit operator enablement at launch. Report enabled capabilities during negotiation and authorize every invocation. No implicit enablement based on desktop detection.

## Browser UI and persisted state

The Vue UI authenticates through the configured external identity flow and calls authorized server APIs; it must not introduce a separate credential directory. Changes to browser session/cookie, CSRF and CORS behavior require specified and tested boundaries before publication. Never persist access/refresh tokens, passwords, private device keys, command/output contents or transferred file payloads through Pinia persistence or browser local storage. Persist only explicitly selected non-sensitive preferences, validate hydration and clear user-scoped state on logout/account change. Persisted device/session identifiers and UI visibility never grant access; server-side authorization remains mandatory. See [frontend state ownership](frontend.md#state-and-persistence).

## Security review and acceptance boundaries

These are security requirements and review criteria, not claims that every proposed bound has independent acceptance. Changes require the relevant owner to settle trust, limits and negative cases before affected implementation. Current executable behavior is owned by source/tests; remaining decisions and acceptance are tracked in Issues #2, #4, #9 and #10.

| Boundary | Proposed default and required evidence |
| --- | --- |
| Device enrollment/credential | The approved signed PKCS#10 CSR still binds UUID, P-256 SPKI and operator approval. WSS uses a fresh 32-byte challenge per socket, ECDSA-P256/SHA256 fixed-length signature, canonical SPKI hash, version/domain/purpose separation, a five-second timeout, an unauthenticated connection budget and bounded route lifetime. Legacy gRPC mTLS is separate. Require negative challenge/signature/replay/revoke tests, independent security review, key rotation/recovery and actual device acceptance. |
| TLS ingress | Coolify alone terminates the external HTTPS certificate. Nginx forwards both WSS paths to server-loopback HTTP 9032, with **no host port 9032**. A forwarded TLS client-certificate header is never authoritative. Verify the genuine external HTTPS/WSS route, origin, websocket forwarding, signed-key proof and registry revocation; synthetic local TLS-proxy tests are not production evidence. |
| Browser session | Same-origin Vue UI and existing Rust server as BFF; server-side OIDC code+S256 PKCE, state/nonce checks, opaque Secure/HttpOnly/SameSite=Lax cookie, CSRF token and Origin checks for mutations. Candidate idle 30 min/absolute 8 h bounds require review with issuer registration, logout/revocation and deployment/CORS policy. No new auth server or browser token persistence. |
| Connected revoke/lifecycle | Deny dispatch immediately after revoke commit and invalidate caches/routes/channel within the accepted bound (candidate 15 s). Revoke is not rollback. Freeze disconnected child retention and orderly shutdown cleanup with client/server agreement and clock/late-packet tests. |

Mechanism references: [Tonic server TLS](https://docs.rs/tonic/latest/tonic/transport/server/struct.ServerTlsConfig.html), [PKCS#10](https://www.rfc-editor.org/rfc/rfc2986), [OAuth security BCP](https://www.rfc-editor.org/rfc/rfc9700) and [CSRF guidance](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html). They establish mechanisms, not evidence that our proposed deployment already works. If a default fails target compatibility, return to its bounded decision owner; do not disable verification or block unrelated foundation work.

## Configuration and audit

Public addresses, transport choice, claim mappings, limits, and device labels are ordinary application/runtime configuration. Secret stores contain credentials and key material only. Never put passwords, tokens, private keys, or production domains into examples or source-controlled defaults.

Audit enrollment, approval/revocation, caller/device/operation identity, permission denials, and command lifecycle. Terminal output, command arguments, clipboard data, and transferred content may contain secrets: omit them by default and make any diagnostic capture explicit and bounded. Expose stable error codes and localizable presentations without leaking credentials.


## Versioned security policy

`docs/security/v1/policy.json` records the v1 security design and required negative evidence for device-bound proof, OIDC/BFF, routing, revocation and recovery. The artifact still requires independent design/security acceptance; it is not an implementation inventory. Refer to Issue #10 for current live evidence and Issue #9 for independent verdict.
