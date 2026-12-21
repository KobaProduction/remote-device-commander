# Remote Device Commander — Coolify HTTPS/WSS deployment

The **existing** Git-backed Coolify application owns the stack:
`KobaProduction/remote-device-commander`, `main`, Base Directory
`/deploy`, Compose `/docker-compose.coolify.yaml`.
No duplicate RDC resource, local Docker deployment or public preview is needed.

The Coolify-specific entrypoint is **generated, fully flattened Compose**:
`node scripts/render-coolify-compose.mjs --write` renders from the canonical
`deploy/docker-compose.yaml`. The checked-in `scripts/verify.sh` requires
`--check` to pass. The generated entrypoint avoids parser-dependent Compose inheritance and explicitly declares both services, the existing named
volume, one managed `SERVICE_URL_SERVER_8080` route and no host-published
preview port. Do not recreate the volume to fix a parser error. Validate
Coolify's deployable parser output and both containers after publication;
a YAML check alone does not prove real runtime health.

## One HTTPS origin, two client-initiated WebSockets

```text
RDC Client (outbound wss://<approved-origin>/device/v1/connect)
    |
    | verified public HTTPS/WSS certificate (Coolify)
    v
Coolify TLS :443 -> server:8080 (Nginx, shares server namespace)
    |       /device/v1/connect -> 127.0.0.1:9032
    |       /device/v1/data    -> 127.0.0.1:9032
    |       /api/, /devices/, /mcp -> 127.0.0.1:9030
    v
RDC Server (Rust): registered P-256 device keys, SQLite, data gateway
```

The client requests the **same HTTPS origin** for both sockets; the auxiliary
is opened lazily by server-authorized demand. Coolify performs public TLS
termination. The internal Nginx-to-Rust hops are plain HTTP/WebSocket on
**loopback only**, in one shared container network namespace. There is
**no host-published 9032**, no per-device mTLS certificate, no certificate
bind-mount and no `RDC_TLS_DIRECTORY` operator input.

An initial device connection is **not authenticated by the WebSocket
upgrade, an IP address or a forwarded header**. Each control/data socket
gets a fresh unpredictable 32-byte server challenge. The client signs a
versioned, purpose-separated message with its own P-256 private key;
the server verifies the signature and approved registered SPKI fingerprint
before permitting any session. Control Hello must match the proved UUID.
The data WSS must additionally match the current server-issued fence
and one-use data admission nonce. Revocation and route changes are checked
continuously. Old signatures are not replayable into a fresh challenge,
and data-channel proof cannot be used on the control channel.

The internal `rdc-server` stores no device private key and the public HTTPS
certificate belongs to **Coolify**, not the RDC container.

## Services and persistent data

- `server`: Rust binary; management HTTP bound to `127.0.0.1:9030`,
  signed-key WSS bound to `127.0.0.1:9032`, SQLite registry in named
  volume `rdc-state`, OTLP exporter.
- `web`: Nginx serves Vue on port `8080`; it shares `server` network
  namespace (`network_mode: service:server`) to reach loopback routes.
- No default device-client container, PostgreSQL or identity-provider
  container. Device clients run natively on their approved machines.
- The **generic** `docker-compose.yaml` supports an optional
  host-loopback-only preview `127.0.0.1:18080`; this is not an
  independently authorized browser surface.

Do not delete/recreate `rdc-state` to repair deployments. SQLite migrations,
restarts, backup and rollback require separate state-preserving acceptance.

## Minimal operator inputs

| Variable | Owner | Meaning |
| --- | --- | --- |
| `RDC_ENCRYPTION_KEY` | Server and privileged local CLI, **protected secret** | One 32-byte random root encoded as 64 hex characters. Distinct HKDF subkeys protect stored device metadata and local API authentication; never send the root in HTTP or to the browser |
| `OTEL_ENDPOINT` | Server, non-secret | Reachable OTLP/HTTP endpoint, mapped to `OTEL_EXPORTER_OTLP_ENDPOINT` |
| `OTEL_BEARER_TOKEN` | Server, protected credential | Required if the OTLP receiver requires Bearer authorization; empty for an unauthenticated collector. In Coolify use the approved Team Shared reference and runtime-only flags. The Rust exporter constructs the Authorization header for all three signals, not an operator-supplied header blob. |

### External OIDC sign-in

The existing ZITADEL remains the external identity provider. Its address is
**not** hardcoded into RDC. Following the [Services Deployment OIDC contract](https://github.com/ArthurKoba/ai-agent-workflow/blob/main/skills/services-deployment/oidc-variables.md), only the server resource receives the OIDC inputs:

| Variable | Value and responsibility |
| --- | --- |
| `OIDC_ISSUER_URL` | Exact trusted HTTPS issuer from existing ZITADEL |
| `OIDC_CLIENT_ID` | Existing RDC public Code + PKCE browser client; fallback MCP audience for same-project preregistration |
| `OIDC_AUDIENCE` | Non-secret ID of the dedicated RDC ZITADEL project, distinct from Briareus; exact MCP audience and source of the derived project scope for DCR clients |
| `MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL` | Protected runtime-only ZITADEL application key export for RDC's own API application (JWT authentication). Includes the client ID, key ID and RSA private key; required with `OIDC_AUDIENCE`. Never sent to the browser or ChatGPT. |
| `SERVICE_URL_SERVER` | Coolify-managed public HTTPS origin, already generated by the domain setting; no manually maintained RDC origin variable |

The Compose passes these settings only to the Rust server; the Vue UI reads
its own authenticated session from `/auth/me`, **not** provider tokens or
configuration in localStorage. The Rust BFF performs authorization-code
exchange, validates the provider's ID token, and issues a secure host-only
session cookie. Its PKCE state and nonce are server-held and single-use.
The BFF requests only `openid`; its verified issuer/subject and expiration
are sufficient. Scopes are application policy, not ENV. Authorization/token
endpoints and signing keys come from discovery. No client secret is needed.
Logout currently invalidates the local BFF session, not the provider session;
no independent post-logout redirect setting is consumed.
The public MCP resource uses the same issuer. For DCR, configure the exact
target project ID as `OIDC_AUDIENCE`; the resource advertises and requests
the corresponding ZITADEL project audience scope and verifies that project ID.
Without this input, retain the previous exact public-client audience for
same-project preregistration. The Machine OAuth application key enables
RFC 7662 introspection of opaque and JWT access tokens. When a project audience
is configured, the key is mandatory to prevent accidental loss of introspection.
Without either, only the previous signed-user-JWT profile remains. There is
no separate mode or scope-list variable and no fallback after introspection
rejection. The resource client must be registered in the dedicated RDC project.
Briareus's machine key and project ID are not interchangeable with RDC's. Protected-resource metadata and
both Bearer challenges advertise `openid profile email offline_access` and the
derived project audience scope; Briareus node-role scopes are not RDC grants.
In ZITADEL register the API application `Remote Device Commander Machine OAuth`
with JWT authentication, then create and download an application key in JSON
format. Store the complete export in a protected Project Shared variable
owned by RDC (e.g. `REMOTE_DEVICE_COMMANDER_MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL`),
and configure only the resource reference
`{{project.REMOTE_DEVICE_COMMANDER_MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL}}` as
`MACHINE_OAUTH_CLIENT_JWT_CREDENTIAL`. Keep Runtime enabled and Buildtime disabled;
preserve JSON and its escaped PEM line breaks exactly. Do not copy the JSON
to source files, ChatGPT, browser-visible configuration or logs. The hosted
ChatGPT integration uses automatic DCR, without manual MCP client registration
or a client secret. Do not revoke or modify Briareus's registration. See the
[connection instructions](../README.md#connect-an-mcp-client) and
[security contract](../docs/security.md#public-mcp-authorization). There is **no** ZITADEL administrative
token in the normal login path. `RDC_ENCRYPTION_KEY` encrypts RDC metadata and
derives the independent local API credential; it does not authenticate to ZITADEL.

The issuer and client ID are optional together to permit the initial
Bearer-only, private RDC deployment. If only one is set, startup fails closed.
Once both are supplied, the server requires a valid HTTPS origin from the
existing Coolify `SERVICE_URL_SERVER`, derives the callback as
`<SERVICE_URL_SERVER>/auth/callback`, and refuses malformed/insecure origins.
Register that exact callback in the existing ZITADEL operator-approved
public Web/PKCE client. **Do not reuse another application's client ID unless
that registration explicitly includes the RDC callback and its trust policy.**
Provider administration and user/role provisioning are independent of login;
Briareus uses its own scoped `OIDC_PROVISIONING_TOKEN` only for node roles,
and this token must not be copied to the RDC runtime. No automated ZITADEL
registration/provisioning command, token file, `identity.json`, new IdP container
or extra schema migration is required. The separate introspection client is
operator-managed.

The browser session is limited to 30-minute idle, eight-hour absolute lifetime and ID
token expiry. Browser calls to the device HTTP Gateway require exact Origin
and session-bound CSRF, even for GET; the server still checks explicit
issuer/subject/device grants on all operations.

`RDC_SERVICE_ISSUER`, `RDC_SERVICE_SUBJECT`,
`RDC_WSS_PUBLISH_IP` and `RDC_TLS_DIRECTORY` are **not** operator inputs.
The autonomous local API principal is `rdc-local/api`, granted access only
to explicitly authorized devices. The API Bearer value is independently
derived with `rdc-server local-api-token` in a privileged local session;
it is **not** the root encryption key. No separate service token or Briareus integration is needed. Optional OIDC issuer and client settings come directly from this resource in Coolify, not from a custom file or administrator token. Login must not be exposed before secure ingress and provider acceptance.

The Coolify parser should discover the optional public OIDC issuer/client
pair, independent project audience and Machine OAuth key reference without
insecure defaults. A partial public pair is invalid; the project-audience
profile requires a valid application key. This key enables opaque-token MCP
compatibility and belongs only to the server runtime, not the browser or build
environment. The old Machine OAuth client ID and secret are no longer runtime
inputs.
For DCR, supply the non-secret target project ID with Runtime enabled and
Buildtime disabled. The scope is derived by the application. For a shared issuer, reference `{{team.OIDC_ISSUER_URL}}` explicitly.
Both inputs must be present together when browser login is enabled. Preserve
the existing client registration when migrating the saved client-ID key. Avoid exposing token values in build args, URL
parameters, browser storage or logs. Verify the actual resolved collector
endpoint from inside the server resource, not merely the existence of the
variable.

## SQLite backup and recovery

For a running SQLite registry, take a consistent snapshot with the SQLite backup
API or `VACUUM INTO` to a new file in a private, operator-owned directory.
Do not copy only the active database file while WAL writes are possible. Protect
the snapshot like the live registry; keep the existing encryption root available
through its protected secret store, separately from the snapshot.

Restore to an isolated database path first, with the original encryption root,
and check integrity, migrations, approved identities, grant incarnations,
revoked/unlinked access, audit and activity. Normal startup retires temporary
registrations and uses a fresh routing epoch. A snapshot represents its capture
time: before reopening ingress, reconcile all later device revocations, grant
withdrawals and identity changes from authoritative records. If that cannot be
done, keep affected devices denied. Never attach a second live writer to the
production volume or restore over an active database/WAL pair. Quiesce the service,
preserve its existing state for rollback, and switch to the checked restored
database only under operator control.

The persistence integration test exercises a consistent SQLite snapshot with
open connections and synthetic identities, then reopens it with the original
key and checks access and history. It is not a production disaster-recovery
drill or proof of recovery from an arbitrary corrupted database.

## Data protection and autonomous local API

`RDC_ENCRYPTION_KEY` must contain **64 hexadecimal characters**, generated
from 32 cryptographically random bytes. Store it as a protected Coolify secret
and provide the same value to privileged local enrollment/administration CLI
processes. Losing it makes previously encrypted metadata unreadable;
**do not rotate it by replacing the variable** without a key-rotation migration.

At rest, the SQLite/PostgreSQL registry encrypts device labels and
architecture descriptions with AES-256-GCM using a purpose-specific
HKDF-SHA256 subkey, fresh per-field nonce, row UUID and column-associated
data. The initial migration creates encrypted metadata columns; subsequent registry migrations must preserve existing encrypted data, device identities and grants. Consult the current migrations and recovery tests before upgrading.
**This is field-level protection, not SQLCipher or full database encryption.**
Device IDs, public-key fingerprints, device grants and audit events remain
unsealed because they are required for identity, filtering or audit. A raw
database dump still exposes that metadata.

A different HKDF subkey becomes an autonomous **local API Bearer token**.
Run `rdc-server local-api-token` in a privileged shell with the root in its
environment to obtain it; handle its stdout as a secret. This derived token
is for the autonomous local HTTP API and standalone local MCP mode. The
configured public `/mcp` resource accepts provider-issued user access tokens
instead and never falls back to the local credential. Never place the root or
derived token in URL parameters, browser code, client installations or logs.
There is no Briareus dependency or extra service token to configure. Local
callers still need per-device grants. Browser OIDC and public MCP OAuth remain separate authentication boundaries; see Issue #10 for current live acceptance.

## Privileged operator enrollment without client certificates

Normal users follow [self-service pairing](../docs/installation.md#pair-the-device); this explicit CLI path is for authorized operator-managed identities, not the default onboarding flow.

1. Generate and securely store an independent P-256 **PKCS#8 private key**
   per device. Create the corresponding signed PKCS#10 CSR.
2. An authorized operator runs
   `rdc-server enroll --device-uuid ... --csr ... --label ...`
   and verifies the request. This registers the proved SPKI fingerprint
   as **pending**, not approved.
3. An authorized operator runs
   `rdc-server approve --device-uuid ... --csr ...` after matching
   the exact pending request. No CA key or client certificate is issued.
4. For the autonomous local API, grant only the intended device:
   `rdc-server grant-access --device-uuid ... --issuer rdc-local --subject api`.
5. Run the device connector with
   `remote-device-commander --server wss://<approved-origin>/device/v1/connect
   --transport wss --device-uuid ... --client-key ... --file-root ...`.
   A `--ca-cert` override is for a deliberate private **TLS edge**
   certificate in isolated testing, not an X.509 device identity.
6. `rdc-server revoke-device --device-uuid ...` invalidates the
   registration and live control/data route. Replacing keys requires
   explicit new/recovery approval; an existing UUID does not authorize it.

No device private key, signed authorization proof or CA signing key belongs
in Git, a Docker layer or a shared browser environment.

## Coolify rollout boundary

1. Use the existing RDC resource and published Git revision; do not
   create another application.
2. Regenerate and verify the flattened Coolify entrypoint (`node
   scripts/render-coolify-compose.mjs --write` then `--check`). Confirm both
   Compose services, shared network namespace, one `rdc-state` volume,
   the *only* managed public receiver `server:8080`,
   and `/device/v1/*` WSS proxy pass to internal `9032`.
3. Confirm the generated Coolify public domain/certificate, access
   restrictions, and `RDC_ENCRYPTION_KEY`/`OTEL_ENDPOINT` values before
   any deployment. A configured URL is **not** evidence it is privately
   restricted. Preserve browser OIDC/BFF and CSRF enforcement; do not expose unauthenticated management endpoints.
4. No Docker host port `9032`, no public raw device WebSocket listener,
   no direct public management port `9030`. Do not turn off TLS
   verification in the client.
5. Once approved, verify actual parser/deployment/container health,
   source domain `wss://.../device/v1/connect` and lazy data WSS,
   denied unknown/changed-key devices, grant/revoke and reconnect behavior.
   The local WSS E2E simulates a TLS-terminating edge; it **does not**
   establish a real public Coolify domain or device hardware acceptance.
6. Real OTLP traces, metrics and logs require collector observation.
   Nginx emits access/error logs to container stdout/stderr; they are
   not automatically three-signal OTLP exporter events.

**Watch Paths** (saved on the one existing resource):

```text
deploy/**
services/server/**
services/frontend/**
shared/**
```

The combined deployment intentionally couples frontend and server image updates.
`services/client/**` does not independently trigger server deployment.

## Local validation

Use `./scripts/verify.sh` from the repository root. The owned
`scripts/test-live-wss-e2e.mjs` launches two server binaries, a client
and a synthetic TLS-terminating relay on random loopback ports, with
temporary SQLite and P-256 credentials. It checks signed-key control/data
WSS, authorized MCP/HTTP/SSE and proxy denial after client restart.
No Docker containers are required for those tests.

Build and isolated fixture success do not establish release readiness. Track actual deployed and physical-target evidence and remaining recovery/security acceptance in Issue #10 and independent Issue #9.

See [security](../docs/security.md), [protocol](../docs/protocol.md),
[auxiliary channel](../docs/data-channel.md), and
[active implementation Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10).
