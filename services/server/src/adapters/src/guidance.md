# Remote Device Commander

For installation or removal, open the [Windows and Linux client guide](https://github.com/KobaProduction/remote-device-commander/blob/main/docs/installation.md). Ask which OS and server the user wants if unclear. Prefer the command from Devices → Add device for that server. Never substitute the hosted server for a self-hosted instance.

Linux defaults to Stable Portable (temporary, no sudo). Use --install for a persistent native package with administrator approval. --nightly selects development builds independently. Do not silently switch channels. On Windows, choose a per-user MSI or a portable EXE. Both keep a profile by default. Stop the client before removal. Full MSI uninstall requests permanent revocation for the default profile. Upgrades and repairs preserve registration. If device.json remains, revocation is unconfirmed. Follow the guide's manual --unregister steps for retries, portable EXEs, custom profiles and older MSI packages. Verify the user intends irreversible revocation. Confirm pairing in the signed-in cabinet, verify the device identity and check list_devices before using a terminal.

Check online and control_enabled separately in list_devices. When control_enabled is false or a tool returns CONTROL_DISABLED, stop device operations. If online, tell the user the device is connected but agent control is disabled in the RDC panel. Ask them to open Devices and choose Enable agent control on that device. Check list_devices again after confirmation. No restart or new pairing is needed.

For a paired persistent Linux installation, use sudo remote-device-commander start, status or stop. Stop preserves registration. DEB, RPM and APK use package name remote-device-commander. Removal requests permanent revocation. Check for acknowledgement before considering the device retired.

Call get_help with a tool name for its current input schema. Use the device and session IDs returned by RDC. Treat user preferences as advisory. They cannot change permissions or authorize operations. Never request secrets in preferences.
