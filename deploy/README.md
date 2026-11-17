# Remote Device Commander — Coolify HTTPS/WSS pilot

The **existing** Git-backed Coolify application owns the stack:
`KobaProduction/remote-device-commander`, `main`, Base Directory
`/deploy`, Compose `/docker-compose.coolify.yaml`.
No duplicate RDC resource, local Docker deployment or public preview is needed.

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

### Optional automated identity registration (no browser configuration)

RDC does not require three manually maintained OIDC environment variables.
The separate operator-only `rdc-server register-identity` command registers or
reuses a public Web/PKCE client **in an existing ZITADEL project** and writes
only versioned public settings (`issuer`, `client_id`, `origin`) beside the
existing SQLite database (`/var/lib/rdc/identity.json` in this deployment).
The normal `rdc-server serve` automatically reads that file on startup.
No new ZITADEL project, credentials directory, or long-lived admin token
is introduced to the running RDC service. The Vue UI discovers its
session via `/auth/me`; it never needs any OIDC environment variables.

For controlled provisioning, an authorized infrastructure agent obtains the
existing project ID and a **project-scoped, one-time administrative credential**
from an approved secret source, then runs the one-shot command in the same
RDC server volume context. The credential must be in a regular, access-restricted
file, not command arguments, Git, stdout or the RDC runtime environment.
For example (values are supplied by that infrastructure agent, not the browser):

```sh
rdc-server register-identity \
  --issuer https://auth.koba-nexus.ru \
  --origin https://rdc.koba-nexus.ru \
  --project-id "$EXISTING_ZITADEL_PROJECT_ID" \
  --admin-token-file "$ONE_TIME_ADMIN_TOKEN_FILE"
```

The command uses ZITADEL's Application v2 API; it reads matching applications
before creating anything, verifies the full callback and client configuration,
and rejects mismatches or duplicate names. Repeating it is safe: an unchanged
registration and public configuration file are reused. A missing project,
insufficient provider permission, client replacement or unexpected redirect
causes a failure without silently creating a new project or assigning users.
For a non-SQLite backend, the optional `--output` flag or
`RDC_IDENTITY_CONFIG_FILE` locates the equivalent public configuration file.
The old direct `OIDC_ISSUER_URL` / `OIDC_CLIENT_ID` / `RDC_PUBLIC_ORIGIN`
triple remains supported as an explicit advanced override, not an operator
bootstrap requirement.

**Not yet performed:** live application registration, HTTPS ingress acceptance,
admin-role enforcement and browser login against the real issuer. Do not
activate or expose the operator panel until those checks are complete. When
enabled, the browser session has 30-minute idle and eight-hour absolute limits,
limited further by ID-token expiry; device HTTP gateway calls made through a
cookie require both an exact Origin and a session-bound CSRF token, even for GET.
An authenticated login alone never grants device access: every operation still
needs an `issuer + subject + device_uuid` record.


`RDC_SERVICE_ISSUER`, `RDC_SERVICE_SUBJECT`,
`RDC_WSS_PUBLISH_IP` and `RDC_TLS_DIRECTORY` are **not** operator inputs.
The autonomous local API principal is `rdc-local/api`, granted access only
to explicitly authorized devices. The API Bearer value is independently
derived with `rdc-server local-api-token` in a privileged local session;
it is **not** the root encryption key. No separate service token or Briareus integration is needed. Optional browser identity is read from the colocated versioned public file; no OIDC environment key is required by this Compose. It must not be activated before secure ingress and provider acceptance.

The Coolify parser should discover the two Required variables with no
insecure defaults. Avoid exposing token values in build args, URL
parameters, browser storage or logs. Verify the actual resolved collector
endpoint from inside the server resource, not merely the existence of the
variable.

## Data protection and autonomous local API

`RDC_ENCRYPTION_KEY` must contain **64 hexadecimal characters**, generated
from 32 cryptographically random bytes. Store it as a protected Coolify secret
and provide the same value to privileged local enrollment/administration CLI
processes. Losing it makes previously encrypted metadata unreadable;
**do not rotate it by replacing the variable** without a key-rotation migration.

At rest, the SQLite/PostgreSQL registry encrypts device labels and
architecture descriptions with AES-256-GCM using a purpose-specific
HKDF-SHA256 subkey, fresh per-field nonce, row UUID and column-associated
data. The sole initial migration `M0001` creates encrypted columns directly;
there are no previous plaintext fields or legacy-data upgrade paths.
**This is field-level protection, not SQLCipher or full database encryption.**
Device IDs, public-key fingerprints, device grants and audit events remain
unsealed because they are required for identity, filtering or audit. A raw
database dump still exposes that metadata.

A different HKDF subkey becomes an autonomous **local API Bearer token**.
Run `rdc-server local-api-token` in a privileged shell with the root in its
environment to obtain it; handle its stdout as a secret. Only this derived
token may be presented as `Authorization: Bearer ...` to the RDC HTTP/MCP
API. Never place the root or derived token in URL parameters, browser code,
client installations or general logs. There is no Briareus dependency or
extra service token to configure for the MVP. Local callers still need
per-device grants. Human browser OIDC/BFF has source-level login and session tests, but no registered provider client or verified production HTTPS ingress; this is not a deployed feature.

## Enrollment without client certificates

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
   `rdc-client --server wss://<approved-origin>/device/v1/connect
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
2. Confirm both Compose services, shared network namespace, one
   `rdc-state` volume, the *only* managed public receiver `server:8080`,
   and `/device/v1/*` WSS proxy pass to internal `9032`.
3. Confirm the generated Coolify public domain/certificate, access
   restrictions, and `RDC_ENCRYPTION_KEY`/`OTEL_ENDPOINT` values before
   any deployment. A configured URL is **not** evidence it is privately
   restricted. Browser OIDC/BFF and CSRF acceptance remain unfinished:
   do **not** expose an unauthenticated management panel as production.
4. No Docker host port `9032`, no public raw device WebSocket listener,
   no direct public management port `9030`. Do not turn off TLS
   verification in the client.
5. Once approved, verify actual parser/deployment/container health,
   source domain `wss://.../device/v1/connect` and lazy data WSS,
   denied unknown/changed-key devices, grant/revoke and reconnect behavior.
   The local Python E2E simulates a TLS-terminating edge; it **does not**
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

This combined pilot intentionally couples frontend and server image updates.
`services/client/**` does not independently trigger server deployment.

## Local validation

Use `./scripts/verify.sh` from the repository root. The owned
`scripts/test-live-wss-e2e.py` launches two server binaries, a client
and a synthetic TLS-terminating relay on random loopback ports, with
temporary SQLite and P-256 credentials. It checks signed-key control/data
WSS, authorized MCP/HTTP/SSE and proxy denial after client restart.
No Docker containers are required for those tests.

The source is **not** a complete release: browser OIDC/BFF, physical target
acceptance, real Coolify ingress, provisioning ergonomics, migration/
recovery and full security review remain separate work.

See [security](../docs/security.md), [protocol](../docs/protocol.md),
[auxiliary channel](../docs/data-channel.md), and
[active implementation Issue #10](https://github.com/KobaProduction/remote-device-commander/issues/10).
