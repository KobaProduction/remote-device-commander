# Install and remove the RDC client

Choose the device that will run commands. Sign in to the same RDC server
in your browser. Examples use the [hosted development server](https://remote-device-commander.koba.nexus).
For your own deployment, replace the HTTPS origin everywhere, including
the Linux `--server` argument. Use the origin without `/mcp`.

| What you need | Setup | Removal |
| --- | --- | --- |
| Windows, installed for your account | [MSI](#windows-msi) | [Unregister and uninstall](#remove-on-windows) |
| Windows, run from a folder | [Portable EXE](#windows-exe) | [Retire the portable profile](#remove-on-windows) |
| Linux, one session | [Temporary launcher](#one-session) | Stop with Ctrl+C |
| Linux, background service | [DEB, RPM or APK](#persistent-service) | [Remove the package](#remove-on-linux) |
| Ubuntu on WSL | [WSL setup](#ubuntu-on-wsl) | [Remove the package](#remove-on-linux) |
| Linux, keep a profile without root | [Portable binary](#linux-portable-binary) | [Retire the portable profile](#remove-on-linux) |

**Replacing an earlier client with a different name?** Stop and uninstall it
with its original installer first. Check that the old registration is retired.
Install the new build and pair it as a new device. The client does not import
older paths, keys or settings. Use a clean folder for a portable installation
and keep old private profiles outside the new transfer root.

**Only need to block the agent?** On the device card, find **Agent control**
and select **Disable**. Wait for **Disabled**. The client stays connected
and existing commands continue. Select **Enable** to restore access. If the
panel asks you to refresh, reload the list to verify the change.
For an account transfer, see [Change accounts](#change-accounts).

## Windows

Download the matching **x64** or **ARM64** build from
[Stable](https://remote-device-commander.koba.nexus/downloads).
Choose [Nightly](https://remote-device-commander.koba.nexus/downloads/nightly)
only for development builds. Use a normal PowerShell window under the
Windows account that will run the client. The launch directory is the
default terminal and file-transfer directory. Choose it deliberately.

### Windows MSI

1. Run the downloaded MSI. It installs the executable for the current user
   and adds it to the user PATH. It does not create a Windows service.
2. Open a **new** PowerShell window and run the first command below.
3. [Pair the device](#pair-the-device). Keep the window open while connected.

```powershell
remote-device-commander.exe --server https://remote-device-commander.koba.nexus
```

If PATH has not refreshed, use the installed executable directly.

```powershell
& "$env:LOCALAPPDATA\Remote Device Commander\remote-device-commander.exe" --server https://remote-device-commander.koba.nexus
```

Windows pairs on first launch. The `register` command is for the Linux service.
Stop with Ctrl+C. Start again with `remote-device-commander.exe`. To inspect the local
profile, run `remote-device-commander.exe --status`. Its default location is
`%LOCALAPPDATA%\remote-device-commander\device.json`.

### Windows EXE

Place the downloaded EXE in a private, writable folder. Rename it to
`remote-device-commander.exe` for these examples. Open PowerShell in that folder.

```powershell
.\remote-device-commander.exe --portable --server https://remote-device-commander.koba.nexus
```

[Pair the device](#pair-the-device). Stop with Ctrl+C. Restart with
`.\remote-device-commander.exe --portable`. This mode keeps `remote-device-commander-data\device.json`
beside the EXE. Omitting `--portable` selects a different profile.

### Remove on Windows

Stop the client with Ctrl+C and keep the computer connected to the server.
Use the Windows account that created the profile. **Revocation is permanent.**
To keep using the same identity later, stop the client and leave it installed.

**MSI with the default profile**

1. Open **Settings → Apps → Installed apps → Remote Device Commander →
   Uninstall**. Full removal automatically requests revocation before removing
   the executable. Repair and version upgrades skip this step.
2. Check `%LOCALAPPDATA%\remote-device-commander`. After server confirmation, the client
   renames `device.json` to `device.revoked.<uuid>`. Reinstalling creates a
   fresh identity on first launch. Keep the archived profile private.
3. If `device.json` remains, revocation is unconfirmed. Windows can still
   finish uninstalling when the client is running or the server is offline.
   Follow [Revocation failed](#revocation-failed). A matching downloaded EXE
   can retry against the default profile without reinstalling.

   ```powershell
   .\remote-device-commander.exe --unregister --config "$env:LOCALAPPDATA\remote-device-commander\device.json"
   ```

**Portable EXE and custom profiles**

Deleting an EXE does not notify the server. Profiles
outside the MSI default directory need manual retirement. For a portable
profile, run this from the executable's folder before deleting it.

```powershell
.\remote-device-commander.exe --portable --unregister --config ".\remote-device-commander-data\device.json"
```

For custom profiles, supply the matching `--data-dir` and `--config` paths.
After manual retirement, wait for `Device registration retired.` and move
the retired profile out of the startup path. Keep unrelated files.

## Linux

In **Devices → Add device**, copy the command for your server. The examples
below use Stable. The panel can also generate a command that downloads
[the launcher from GitHub main](https://raw.githubusercontent.com/KobaProduction/remote-device-commander/main/services/frontend/public/scripts/connect.sh).
Both sources fetch release assets from GitHub and connect to the selected
RDC server. Review the script before running it with elevated privileges.

Add `--nightly` after the launcher arguments to explicitly
select Nightly. A missing Stable build never selects Nightly automatically.
The launcher selects x86-64, ARM64 or ARMv7 hard-float and verifies the
release download against SHA-256. ARMv7 RPM packages are unavailable.

### One session

Run as your regular user. No system package or service is installed.

```sh
curl -fL --progress-bar --connect-timeout 15 --max-time 60 https://remote-device-commander.koba.nexus/scripts/connect.sh | sh -s -- --server https://remote-device-commander.koba.nexus
```

[Pair the device](#pair-the-device). Stop with Ctrl+C. Disconnect retires
the temporary device. The launcher cleans up its private directory on normal
exit and handled signals. A forced kill can leave files behind. The next
launch creates a new identity and requires confirmation again.

### Persistent service

**The service runs as root with file access rooted at `/`.** Use it only
when the agent should have those privileges. For user-level access, choose
the [portable binary](#linux-portable-binary).

**1. Install the package.** The installer creates the service and its private
directories. A fresh install enables autostart on systemd or OpenRC.
The installer leaves the service stopped until registration.
On Debian and Ubuntu the launcher downloads a verified DEB and passes it to
APT. It does not add an APT repository. RPM and APK are also supported.
Alpine requires the trusted release signing key in advance. Omit `sudo` in a root shell.

Stable

```sh
curl -fsSL https://remote-device-commander.koba.nexus/scripts/connect.sh | sudo sh -s -- --install
```

Nightly development build

```sh
curl -fsSL https://remote-device-commander.koba.nexus/scripts/connect.sh | sudo sh -s -- --nightly --install
```

**2. Register once.** Check `remote-device-commander --help` for `register`.
If absent, follow [Older Linux builds](#older-linux-builds). For the hosted server run

```sh
sudo remote-device-commander register
```

For a self-hosted server, specify its HTTPS origin during registration,
even if you supplied it to the installer.

```sh
sudo remote-device-commander register --server https://your-rdc-server
```

[Confirm the device in your browser](#pair-the-device). After approval,
`register` starts the service and exits. Check `sudo remote-device-commander status`
and look for **Online** in **Devices**. If interrupted before approval, repeat
the same command with the service stopped. If only startup failed, retry
`sudo remote-device-commander start`. The service profile lives at
`/var/lib/remote-device-commander/device.json`.

**Service controls.**
To pause and reconnect without losing registration, use `sudo remote-device-commander stop`
and `sudo remote-device-commander start`. Stopping leaves boot settings unchanged.
To disable autostart, use `sudo systemctl disable remote-device-commander.service`
or, on OpenRC as root, `rc-update del remote-device-commander default`.

**Upgrade an existing installation.** Stop the service, rerun the installer
for the desired channel and start the service again. An upgrade keeps the
paired profile and existing boot policy. Removing the package first requests permanent revocation.

### Ubuntu on WSL

Open the Ubuntu terminal and run `ps -p 1 -o comm=`. If it prints `systemd`,
follow [Persistent service](#persistent-service) inside Ubuntu. Open the pairing link in your Windows browser.

If systemd is off, [enable it in WSL](https://learn.microsoft.com/windows/wsl/systemd)
before starting the service. Autostart applies when Ubuntu starts. It does
not launch Ubuntu at Windows sign-in. While the distribution is stopped,
the device is offline.

### Older Linux builds

If the installed client lacks `register`, use this one-time foreground
command for a new service profile. Substitute your own HTTPS origin if needed.

```sh
sudo -i
cd /var/lib/remote-device-commander/files
remote-device-commander --data-dir /var/lib/remote-device-commander --file-root /var/lib/remote-device-commander/files --server https://remote-device-commander.koba.nexus --once
```

After approval and connection, press Ctrl+C and run `exit` to leave the root
shell.

If you already registered with version 0.1.34, skip the foreground command.
For these older builds, start the service and enable it once on systemd with
`sudo systemctl enable --now remote-device-commander.service`. On OpenRC, run
`rc-update add remote-device-commander default` and `remote-device-commander start`
as root.

### Linux portable binary

Download the Linux executable for your CPU from [Stable](https://remote-device-commander.koba.nexus/downloads)
or [Nightly](https://remote-device-commander.koba.nexus/downloads/nightly).
Place it in a private, writable folder as `remote-device-commander`. From that folder run

```sh
chmod 700 ./remote-device-commander
./remote-device-commander --portable --server https://remote-device-commander.koba.nexus
```

[Pair the device](#pair-the-device). Stop with Ctrl+C. Restart with
`./remote-device-commander --portable` to reuse `remote-device-commander-data/device.json`. The manual binary
keeps its identity across launches. The one-session launcher adds
`--temporary` and creates a fresh directory each time.

### Remove on Linux

**Package removal requests permanent revocation.** Keep the host connected
to the RDC server. If you only need a pause, use the service `stop` command.
For removal, choose one row for your package manager.

| Installed package | Removal command |
| --- | --- |
| Debian or Ubuntu (DEB) | `sudo apt remove remote-device-commander` |
| Fedora or RHEL (RPM) | `sudo dnf remove remote-device-commander` |
| RPM without DNF | `sudo rpm -e remote-device-commander` |
| Alpine (APK), as root | `apk del remote-device-commander` |

After acknowledgement the removal hook saves the old profile privately as
`/var/lib/remote-device-commander/device.revoked.*` and preserves user files. Reinstalling
requires fresh pairing. A package upgrade does not request revocation.
If the hook warns that it could not confirm revocation, the profile remains
in place. See [Revocation failed](#revocation-failed).

**Manual portable binary.** Stop with Ctrl+C. For permanent retirement,
run the following from the folder containing the executable.

```sh
./remote-device-commander --portable --unregister --config ./remote-device-commander-data/device.json
```

Wait for `Device registration retired.` before removing the binary and
retired profile. Keep any unrelated files. The temporary launcher requires
no package removal.

## Pair the device

1. Open the private HTTPS link printed by the client, or enter its one-time
   code under **Devices → Add device**. Sign in to the intended account.
2. Check the device details and choose **Confirm device** within ten minutes.
   Never send the link, code or `device.json` to an agent.
3. After approval the panel clears the pairing URL. An expired link also
   returns to the device list. If the device is already listed, check its
   status before starting another registration.
   Check **Devices** for an online connection. In your
   [MCP client](../README.md#connect-an-mcp-client), call `list_devices`.
   Confirm the device ID, `online: true` and `control_enabled: true`.

### Change accounts

Stop the persistent client first. Choose **Remove device** in the old
account. On Windows, run `remote-device-commander.exe --pair` for the
default MSI profile. For the Linux service, use the existing profile explicitly.

```sh
sudo remote-device-commander --data-dir /var/lib/remote-device-commander --file-root /var/lib/remote-device-commander/files --pair --once
```

Approve in the new account. On Linux, wait for the connection, press Ctrl+C
and restart the service. This keeps the identity and local files. A permanently
revoked identity cannot be paired again.

### Revocation failed

An offline device can still have a valid registration. Retain the profile
and check server reachability and support for `--unregister`. If you still
have the matching client, retry with the same profile after stopping it.
Use **Remove device** to unlink your account immediately. For irreversible
revocation without the client, ask the server operator to revoke the device
by UUID. Unlinking alone allows future pairing.

### Local diagnostics

Run `--info` to print system and build information without connecting.
Use `--verbose` only in a private console because it may show commands
and terminal output. The default counters describe control traffic.
For a persistent profile, stop the client before using `--logout` to pause
future connections. Use `--resume` and start it again to reconnect. Both
options keep the registration. Use the same profile selector as on launch.

### Troubleshooting

| Symptom | What to check |
| --- | --- |
| No Stable download | A Stable release must be published first. Choose Nightly explicitly only if a development build is appropriate. |
| APT cannot locate the package | Use the [installer](#persistent-service) to download the DEB. |
| Pairing expired | Repeat `register` for the Linux service or restart the foreground client. Use the new link or code. |
| Profile locked | Stop the foreground process or service using this profile before pairing or unregistering. |
| Device offline | Check the selected server, client process and service status. `--status` only checks local state. |
| Device online, agent denied | Select **Enable** under **Agent control** on the device card and refresh `list_devices`. |
| Different profile selected | Repeat the original `--portable` or `--data-dir` option. With a custom directory, pass both `--data-dir PATH` and `--config PATH/device.json` when unregistering. |

See [client startup and packaging](platforms.md#native-client-startup-and-packaging)
for profile locations, local pause and resume, file roots and supported targets.
