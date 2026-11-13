# Device client runtime checkpoint

`rdc-client --self-check` runs a short native PTY/ConPTY command and a SHA256-verified binary file roundtrip in an owned temporary directory. No server or reference-device connection is used. `--version` and `--help` remain available.

The implemented connection CLI is:

```text
rdc-client --server https://localhost:9031 --transport grpc --device-uuid <uuid> --ca-cert <ca.pem> --client-cert <approved-device.pem> --client-key <device-key.pem> --file-root <owned-directory> [--once]
```

WSS uses `--transport wss --server wss://localhost:9032/device/v1/connect`. Identity files must already be operator-provisioned and approved. Both adapters require verified TLS1.3 and the same versioned Protobuf envelope. `--once` requires Welcome and a current-fence heartbeat reply within five seconds. Normal mode retains the client boot identity while reconnecting.

The current live offer enables terminal only. Native Start/List/Read/Write/Resize/Terminate commands map through client-owned application ports; every effect checks the complete current route. Accepted launch operations record identical retransmissions, payload conflicts and indeterminate IO without automatic replay. Input uses explicit session UUIDs and ordered sequences. Native terminal output uses independent byte cursors and bounded retention.

Binary upload/read adapters exist and have isolated OS tests; their live wire dispatch is still pending. Search and live HTTP proxy dispatch are pending. The proxy offer is false, and `--enable-http-proxy` currently fails with CapabilityDisabled. No remote message can enable it.

The explicit `owned-server-integration` test profile runs both actual built-client `--once` paths against an already-running owned approved local server. Supply `RDC_OWNED_TLS_FIXTURE_DIR`, `RDC_OWNED_DATA_ROOT` and `RDC_OWNED_DEVICE_UUID`, then run `cargo test -p rdc-client --test owned_mtls --features owned-server-integration`. Missing inputs fail; this profile is not a substitute for fixture provisioning or the default unit suite.

This is a build/runtime checkpoint. Actual approved mTLS connection evidence, both-transport terminal acceptance, process-tree cleanup, complete retention/reconciliation, protected credential provisioning, client OTLP signals and platform/embedded acceptance remain open. Windows short-process and isolated binary IO tests do not establish Linux or embedded support. Final shared CI/hook integration belongs to the designated build owner.
