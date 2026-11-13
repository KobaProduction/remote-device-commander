# Server checkpoints

The S0 server provides real inventory HTTP handlers and deterministic OpenAPI export. Its ephemeral local runtime has no devices until a registry adapter is composed; it never reports simulated remote I/O as success.

Run `cargo run -p rdc-server -- export-openapi --output contracts/http/openapi.json` to reproduce the schema without external services. Run `cargo run -p rdc-server -- serve --ephemeral` for loopback-only management HTTP. Requests fail with 401 by default. Explicit `--trusted-service` requires server-only `RDC_SERVICE_TOKEN` (at least 32 non-whitespace bytes), `RDC_SERVICE_ISSUER` and `RDC_SERVICE_SUBJECT`. This mode does not trust forwarded identities and does not grant device access by itself. Browser OIDC/BFF and persistent storage are subsequent server checkpoints.

Stable operations: `listDevices` and `getDevice`. Lists are grant-filtered; missing and inaccessible detail reads share 404. Nullable fields are always present; u64 generations use decimal strings. OpenAPI is derived from the actual registered handlers.

C1 implementation design was independently accepted by the client executor against `contracts/security/v1/policy.json` SHA256 `7c04bbbe78c6f0d39b27ab716e8802671ec7ce23b420f56751aa83263bc60173`, existing security contract and independent guidance. This accepts implementation of the specified mechanisms and bounds; real TLS/issuer/browser/lifecycle evidence remains required.
