# Remote Device Commander — pilot deployment (Nginx / Docker / Coolify)

One **existing** repository and workspace: `KobaProduction/remote-device-commander`.
This folder contains deployment definitions; it is **not** another project.
This is a private pilot, not a production release. The existing Coolify resource
is Git-backed; a previous deployment was blocked by missing required values
before RDC image build. Do not create another resource.

## What runs

| Container | Purpose | Reachability |
| --- | --- | --- |
| `server` | Rust RDC Server, SQLite registry, device mTLS WSS/gRPC and OTLP exporters | Management HTTP **127.0.0.1:9030** inside the container network namespace; device mTLS WSS **127.0.0.1:9032** on the Docker host only |
| `web` | Vue production assets served by **Nginx**, same-origin HTTP reverse proxy | Nginx listens on port **8080 inside the server network namespace**; no independent Docker network or host port |
| optional `rdc-client` | Build from `services/client/Dockerfile` to test an **isolated Linux container** as a device | Not part of default Compose. Native device clients run on Windows/Linux machines |

A single Compose resource creates two persistent containers, **not two deployments**.
The HTTP proxy is Nginx. There is no PostgreSQL/Valkey container, no
standalone SQLite container, and no extra identity provider in this pilot.

**Important implementation constraint:** `rdc-server serve` rejects management
binds outside loopback. Therefore Nginx uses `network_mode: service:server`
and proxies to `http://127.0.0.1:9030` **in the shared network namespace**.
Generic Compose supports this; the **actual Coolify parser must preserve it**.
Coolify's HTTPS proxy must target the `server` service on **8080**, where
Nginx is listening. Never target Rust HTTP `9030` directly, and do not let
Nginx terminate or replace the **device mTLS WSS** on TCP `9032`.

## Critical current limitations

- The server already validates a private technical Bearer credential and per-device
  grants. Like Briareus V1, only the service token is operator-supplied:
  `RDC_SERVICE_TOKEN`. Its principal is the fixed internal
  `issuer=rdc-internal, subject=service`, **not** an OIDC user or provider.
  Device WSS currently requires mTLS with a verified certificate **per device**.
  Coolify TLS protects browser HTTPS, but ordinary HTTP reverse-proxy TLS
  termination cannot replace RDC's client-certificate verification.
  Do not remove mTLS without a tested replacement device identity protocol.
- **Human browser OIDC/BFF sessions are not implemented.** The Vue app is
  currently a device-inventory foundation. Its management requests return
  **401 without a supported browser session**. Publishing a domain or adding
  a separate login screen does **not** make the panel fully authorized.
- Keep the first deployment private, with a closed/approved network or SSH
  tunnel. Expose a public panel only after BFF authorization and CSRF/session
  acceptance. The Coolify source contains one managed URL declaration for
  `server:8080`: inspect its generated domain and enforce this decision
  **before activating** the resource.
- The source has a tested OTLP exporter for three signals (traces, metrics,
  logs), but request-level runtime instrumentation and real collector delivery
  are **not yet accepted end-to-end**. The Nginx access/error logs currently
  go to container stdout/stderr; they are *not* directly emitted over OTLP.
  Do not claim a healthy endpoint proves three-signal delivery.

## Files and entrypoints

- `docker-compose.yaml` — generic Compose, usable without Coolify.
- `docker-compose.coolify.yaml` — Coolify entrypoint using `extends`
  of the same two services; redeclares the `rdc-state` volume.
- `services/server/Dockerfile` / `services/frontend/Dockerfile` — Rust multi-stage and
  Vue+Bun multi-stage, respectively. Web runtime is **nginx:1.30.6-alpine**.
- `services/frontend/nginx.conf` — static SPA, management/MCP routes, streaming HTTP/SSE
  without proxy buffering; **does not inject** the service Bearer token.
- `services/client/Dockerfile` — optional isolated test device only.
- `.env.example` — names of settings, no actual secrets.

Build contexts are the **repository root**, `..` from this folder.
Dockerfiles and their corresponding ignore files belong to their owning services.
Dockerfile-specific ignore files exclude `target`, `node_modules`,
private key material, and local runtime data to avoid multi-gigabyte copies.

## Environment variables

| Key in Coolify/Compose | Required | Destination/meaning |
| --- | --- | --- |
| `RDC_SERVICE_TOKEN` | Yes, **secret** | Only the `server` container; technical Bearer identity, **never** the browser or Nginx |
| `RDC_TLS_DIRECTORY` | Yes | Absolute directory **on destination Docker host**, containing `server.pem`, `server.key`, `device-ca.pem` |
| `OTEL_ENDPOINT` | Yes | Collector URL reachable **from the server container**, typically OTLP/HTTP on port 4318; mapped to `OTEL_EXPORTER_OTLP_ENDPOINT` |

`RDC_DATABASE_URL=sqlite:///var/lib/rdc/registry.db?mode=rwc` and
`OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf` are stable deployment values
inside Compose, not redundant operator inputs. For a technical gateway caller,
create device access grants for `--issuer rdc-internal --subject service`;
**do not** grant that internal principal broader permissions than needed.
`OIDC_ISSUER_URL` is a separate future external OIDC verification input,
not an alias for the removed `RDC_SERVICE_ISSUER`.

Configure secret value and scope in the approved Coolify/secret provider.
For a private pilot, avoid new/duplicate shared identities. Do not put
private key, token or a CA signing key in Git, Dockerfile, build args,
frontend runtime ENV, logs or this document. A Coolify variable marked
Required may still be marked Required after being filled.

### TLS and storage prerequisite

The current Compose expects a read-only certificate directory bound into the
server container. It may be provisioned as protected container-managed files
or storage when the Compose/Coolify mount contract is migrated and verified;
**the private keys must not be embedded in a published Docker image**.
For the current host-directory mount, provide these **exact filenames**:

- `server.pem`: trusted serverAuth certificate with SAN matching the actual
  hostname used by the RDC Client WSS URL.
- `server.key`: matching server private key; readable by container UID 10001.
- `device-ca.pem`: **public** CA certificate trusted for enrolled device
  client certificates.

The CA **signing private key must remain outside this mounted directory and
outside the persistent server**. Do not relax certificate verification to
make connectivity work. A wrong SAN or unreachable TCP 9032 is a blocker,
not an invitation to terminate device TLS at the HTTP proxy.

The named Docker volume `rdc-state` owns the SQLite registry and its
journal files. Do not delete or recreate it during restart/upgrade. No
separate database container is used. Snapshot/backup before schema
migration or destructive changes; keep a previous image revision available
for rollback. The cert directory is **not** a volume holding the CA key.
Docker stops the Rust server with SIGINT and a 20-second grace period so
the actual shutdown code can drain WSS and flush bounded OTLP providers.

## Coolify — exact setup steps

1. Deploy only a **published and validated RDC source revision** from
   `KobaProduction/remote-device-commander` on branch `main`.
   The service workspaces are published; check the intended commit before
   every deployment. Do not build uncommitted workspace changes.
2. Reuse the **existing** Coolify Git-backed Docker Compose application
   `Remote Device Commander` under `Koba Infrastructure / production` on
   the Tambov server. Do **not** create another RDC resource or select
   another destination.
3. Select the reviewed Git branch (normally `main`). Set
   **Base Directory** to `/deploy` and
   **Compose Location** to `/docker-compose.coolify.yaml`.
   Check the build context resolves to the repository root. Do not paste
   separate copies of the two manifests into separate Coolify resources.
4. Let Coolify parse the source and inspect **Deployable Compose** before
   any startup. Verify exactly two services (`server`, `web`),
   both Dockerfile builds, inherited `web.network_mode: service:server`,
   the single `rdc-state` volume, certificate bind mount, and the expected
   `server:8080` managed route. **Reject a parser result that injects
   `web.networks` alongside `network_mode`, loses `extends` files,
   maps a public domain directly to 9030, or makes a second public web API.**
5. In resource Environment Variables set the three required operator inputs
   above, using an approved protected credential reference for
   `RDC_SERVICE_TOKEN`. `OTEL_ENDPOINT` must be a reachable collector;
   if the collector is in another Coolify resource/network, verify actual
   network connectivity/approved predefined-network membership or use a
   trusted reachable HTTPS OTLP endpoint. Do not assume a network display
   label creates connectivity.
6. Device mTLS WSS remains bound to host loopback `127.0.0.1:9032`.
   There is no configurable host publish IP. Real remote-device ingress
   is not available with this pilot configuration. Before enabling it,
   implement and validate a specific route preserving client-certificate
   identity (for example TCP TLS passthrough), or replace mTLS with an
   independently reviewed application-level device proof-of-possession
   protocol over Coolify HTTPS/WSS. Do not publish plain WSS or a generic
   HTTP proxy path as if either provided mutual TLS.
7. Ensure the generated Coolify URL for `SERVICE_URL_SERVER_8080` is
   private/restricted for the current pilot, or **do not activate the
   public route**. Browser OIDC/BFF is missing. Do not confuse a
   Coolify-panel login with RDC's own browser authorization.
8. Start the single Compose application in Coolify. Expected containers:
   `server` (Rust + SQLite) and `web` (Nginx + Vue).
   The `web` healthcheck waits for the server's healthcheck.
   Do **not** start an additional `rdc-client` container on the
   production host to pretend that host device management works.
9. Check the application's parsed configuration, container status and logs,
   then perform the real checks below. Coolify `finished` is not a
   real-device or telemetry acceptance result.

**Watch Paths** (repository-relative; save/verify actual resource values):

```text
deploy/**
services/server/**
services/frontend/**
shared/**
```

Because this is initially a **single combined pilot stack**, touching any
of the consumed sources may rebuild both images. Split frontend/backend
deployment resources later only after their update lifecycle and backend
loopback access contract are redesigned and separately tested.

## Generic Docker Compose (without Coolify)

Run in the Docker host checkout, after providing a local untracked
`deploy/.env` or equivalent approved secrets.
Do not run inside the Briareus Server tool container (it has no Docker CLI).

```sh
cd /path/to/remote-device-commander/deploy
docker compose -f docker-compose.yaml config --quiet
docker compose -f docker-compose.yaml build server web
docker compose -f docker-compose.yaml up -d
docker compose -f docker-compose.yaml ps
```

Defaults expose only `127.0.0.1:18080` for **private UI preview** and
`127.0.0.1:9032` for local/SSH-tunneled mTLS device testing. Remote device
clients cannot connect directly until a separately approved ingress exists. Both Docker mappings are
owned by the **server** service because Nginx shares its network namespace.
If using an SSH tunnel, point the browser at the local forwarded 18080.
The preview UI is **not authenticated/functional** until BFF is added.

## Verification after first deploy

1. `server` health: management loopback returns the expected **401**
   for unauthenticated `GET /api/v1/devices`. This proves listener and
   denial behavior only. `web` health: Nginx serves the SPA on 8080.
2. Verify **technical service Bearer** can list only explicitly granted
   devices. Without grants, an empty/denied result is expected.
   Do not inject its token into Nginx or the browser.
3. For a registered real device, run a native client with the **approved**
   certificate and exact URL shape
   `wss://<device-server-name>:9032/device/v1/connect` plus
   `--transport wss --device-uuid ... --ca-cert ... --client-cert ...
   --client-key ... --file-root ...`. Confirm real connected status,
   terminal command lifecycle, file transfer, reconnect, revocation,
   proxy-off denial, and authorized on-demand Data WSS. The cert SAN
   must match the URL authority.
4. Enrollment/approval is **not automated** by Compose. The server CLI
   supports `enroll`, `approve`, `grant-access` and
   `revoke-device`. **Approval requires a separate CA signing private key**:
   perform it in a narrowly scoped operator-controlled one-shot signing
   context, never with the CA key mounted into the persistent server.
5. Confirm actual OTLP/HTTP traffic from the **server container** to
   `OTEL_ENDPOINT`, and observe `rdc-server` traces, metrics and logs
   in the collector/SigNoz. The telemetry test proves three-signal
   exporter wiring with an artificial probe; **it does not prove normal
   requests emit complete telemetry**. Nginx logs go to Docker logs;
   collecting those needs an approved Alloy/collector integration.
6. Stop/restart the stack without deleting `rdc-state`; verify registry
   persistence, enrollment retention and reconnect. Repeat deployment
   without losing data, then verify rollback to a compatible known-good
   image/version. Do not claim production acceptance from these steps alone.

## Acceptance status

- **Implemented in service-owned folders:** Nginx/Dockerfile in frontend,
  Rust Dockerfile in server; **in deploy/** one generic Compose and one Coolify extends entrypoint,
  private preview port, direct mTLS WSS port, SQLite volume and OTLP input.
- **Still to verify:** real Docker image build and container startup on
  the approved server; actual Coolify parser/network_mode handling and private
  ingress restrictions; TLS volume permissions; remote device ingress;
  real collector delivery; physical Windows/Linux device acceptance;
  external OAuth/OIDC BFF and complete panel.
- **Current deployment status:** the source has been committed to `main`,
  and an existing Coolify resource has attempted an automatic deployment.
  It failed before RDC image building because required secret, TLS directory
  and OTLP endpoint values were missing. No RDC runtime containers, live TLS
  secrets or public production route have been accepted.

The authoritative project plan/acceptance remains
`https://github.com/KobaProduction/remote-device-commander/issues/10`.
