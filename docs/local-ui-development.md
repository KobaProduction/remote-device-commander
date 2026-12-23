# Local frontend development (RDC)

Use the isolated Rust API and the real Vue application instead of a static card fixture or a production Coolify deployment. This workflow follows the local Vite/browser loop used by Briareus V1, but retains RDC's own domain, API and authentication contracts.

From the RDC repository root, start two **persistent Server Hand jobs**:

```sh
cd services/server
cargo run --locked --offline -p rdc-server-adapters --example local_ui_dev --features local-ui-dev
```

```sh
cd services/frontend
VITE_RDC_LOCAL_UI_DEMO=1 RDC_LOCAL_UI_BACKEND=http://127.0.0.1:19030 \
  __VITE_ADDITIONAL_SERVER_ALLOWED_HOSTS=server-mcp-hand \
  bunx vite --host 0.0.0.0 --port 5197 --strictPort
```

Open `http://server-mcp-hand:5197/devices` using the **Briareus V1 Playwright Internal** browser. The backend binds only to `127.0.0.1:19030`; Vite proxies `/api` and `/auth` to it. HMR updates the complete application. Verify backend reachability with `curl -fsS http://127.0.0.1:19030/auth/me` and `curl -fsS http://127.0.0.1:5197/api/v1/devices` from the Server workspace.

The `local-ui-dev` Cargo feature gates a standalone development example, **not** a production authentication mode. It starts the real HTTP router, account-scoped SQLite grants, and six synthetic devices with version/channel metadata. A local-only session façade passes a process-local cookie to the real browser authorization verifier, while `/auth/me` returns its matching session context. No browser credential or production OAuth token is stored. Mutations such as device aliases go through the actual API and SQLite. Data is discarded when the example exits. Two devices expose **simulated online projections** (no actual WSS client or executable device channel); three remain offline and one is suspended. The page labels this explicitly when `VITE_RDC_LOCAL_UI_DEMO=1`. Capability offers, different versions/channels, long labels, disabled control, and success/failure activity records exercise real inventory and activity HTTP handlers backed by SQLite. Do not treat simulated connectivity or operation history as a verified live client.

Do not connect this rig to production services, copy its session façade into normal server startup, or publish the dev feature in a deployed binary. Use focused frontend checks and the Internal browser during visual iteration; run the full release gate only at the release boundary. Stop only the jobs belonging to this RDC worktree when finished.
