# Remote Device Commander MCP

Remote Device Commander (RDC) lets an AI agent run terminal commands, transfer
files and reach explicitly enabled local HTTP services on your Windows or
Linux device. The client opens an outbound connection to your RDC server.
You decide which devices the agent can use.

**[Install or remove the client](docs/installation.md)** · [Open the hosted panel](https://remote-device-commander.koba.nexus) · [Self-host RDC](deploy/README.md)

## Connect a device

| Platform | Start here | Remove |
| --- | --- | --- |
| Windows x64 or ARM64 | [Per-user MSI or portable EXE](docs/installation.md#windows) | [Windows removal](docs/installation.md#remove-on-windows) |
| Linux | [One session](docs/installation.md#one-session) or [persistent service](docs/installation.md#persistent-service) | [Linux removal](docs/installation.md#remove-on-linux) |
| Ubuntu on WSL | [WSL setup and startup](docs/installation.md#ubuntu-on-wsl) | [Ubuntu removal](docs/installation.md#remove-on-linux) |

Sign in to the panel on the same server as the client. Open the private link
printed in the terminal, verify the device and select **Confirm device**.
Keep the link and code private.

### Linux service quick start

The [native package](docs/installation.md#persistent-service) installs a
**root service** even before pairing. For a new installation on systemd
with the hosted server, run these commands in order. If `register` is missing
from `remote-device-commander --help`, use the [older build instructions](docs/installation.md#older-linux-builds).

```sh
curl -fsSL https://remote-device-commander.koba.nexus/scripts/connect.sh | sudo sh -s -- --install
sudo remote-device-commander register
```

Fresh installs enable autostart. Browser approval starts the service.
Use `sudo remote-device-commander status` to check it. For versions through
0.1.34, see [manual startup](docs/installation.md#older-linux-builds).

Check that the device is online in **Devices**. For Nightly, OpenRC or a
self-hosted server, see the [installation guide](docs/installation.md#persistent-service).

## Connect an MCP client

Add a custom MCP server in ChatGPT, Codex or another compatible client.

| Setting | Hosted development instance |
| --- | --- |
| Name | Remote Device Commander |
| Endpoint | `https://remote-device-commander.koba.nexus/mcp` |
| Transport | Streamable HTTP over HTTPS |
| Authentication | OAuth |
| Optional icon | [logo.png](https://remote-device-commander.koba.nexus/logo.png) |

For a self-hosted server, use its HTTPS origin with the same `/mcp` path.
In ChatGPT, leave the OAuth client ID and secret empty for dynamic registration.
Sign in with the account that paired the device and review the tool permissions.
Never paste server keys or session cookies into the connector.

Ask the agent to list your devices. Check the device ID, connectivity and
control permission before running a command. The HTTP proxy requires
`--enable-http-proxy` on a supported client and accepts only loopback targets.

## Manage access

- In **Devices → Agent control**, choose **Disable** to block new terminal,
  file and proxy operations. The device can stay online and running processes
  continue. Wait for **Disabled**. Choose **Enable** to restore access.
- `sudo remote-device-commander stop` disconnects the Linux service and keeps
  its registration. Use `sudo remote-device-commander start` to reconnect.
- **Remove device** unlinks the account. Pairing again requires confirmation.
- **Permanent revocation** retires the device identity. Follow the
  [removal steps for your platform](docs/installation.md) before deleting the client.

## Agent instructions

Call `read_skill_first({})` for the [installation guide](docs/installation.md),
developer instructions and enabled account preferences. Use
`get_help({"tool":"start_process"})` for a tool's current input schema.
Edit preferences under **Agent instructions** in the panel. Agents can read
them, so keep secrets out. Preferences grant no permissions.

## Documentation

- [MCP tools and diagnostics](docs/mcp-compatibility.md) · [Authentication and permissions](docs/security.md)
- [Deployment and OAuth](deploy/README.md#external-oidc-sign-in) · [Platforms and packaging](docs/platforms.md)
- [Architecture](docs/architecture.md) · [System model](docs/system-model.md) · [Rust stack](docs/stack.md) · [Frontend](docs/frontend.md)
- [HTTP API](docs/http-api.md) · [Protocol](docs/protocol.md) · [Data channel](docs/data-channel.md) · [HTTP proxy](docs/http-proxy.md)
- [Design references](docs/references.md) · [Release readiness](https://github.com/KobaProduction/remote-device-commander/issues/10)

## Development

The [client](services/client) and [server](services/server) are separate Rust
workspaces. The [web panel](services/frontend) uses Vue, TypeScript and Bun.
See [development setup](docs/development.md) and [build tooling](docs/build-tooling.md).
Coding agents must follow [AGENTS.md](AGENTS.md) and verify Serena before editing.

Enable the tracked pre-push hook in each checkout and run the quality gate.

```sh
git config --local core.hooksPath .githooks
./scripts/verify.sh
```

## License

[MIT](LICENSE), copyright Arthur Koba.
