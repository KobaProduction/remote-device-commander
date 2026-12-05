#!/usr/bin/env python3
"""Native Windows client/profile acceptance, using only disposable identities."""
import base64
import ctypes
from ctypes import wintypes
import json
import msvcrt
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import uuid

ORIGIN = "https://fixture.invalid"
PREFIX = b"RDC-DPAPI-USER-v1\0"


def run(binary, cwd, env, *args, succeeds=True, expected=None):
    command = [str(binary), *map(str, args)]
    result = subprocess.run(
        command, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
        capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30,
    )
    label = args[0] if args else "<no arguments>"
    assert result.returncode == (0 if succeeds else 1), (
        f"unexpected exit {result.returncode} for {label}: {result.stderr[-500:]}"
    )
    if expected is not None:
        assert expected in result.stderr, f"missing diagnostic for {label}"
    return result


class Blob(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("data", ctypes.POINTER(ctypes.c_ubyte))]


def unprotect(document):
    """Independent Windows API oracle for this test's own generated key only."""
    stored = base64.b64decode(document["private_key_base64"], validate=True)
    assert stored.startswith(PREFIX)
    entropy = (
        "RDC-DEVICE-KEY-v1\0" + document["server"] + "\0" + document["device_uuid"]
    ).encode("utf-8")
    ciphertext = stored[len(PREFIX):]
    source = (ctypes.c_ubyte * len(ciphertext)).from_buffer_copy(ciphertext)
    salt = (ctypes.c_ubyte * len(entropy)).from_buffer_copy(entropy)
    incoming = Blob(len(ciphertext), source)
    additional = Blob(len(entropy), salt)
    output = Blob()
    decrypt = ctypes.WinDLL("crypt32", use_last_error=True).CryptUnprotectData
    decrypt.argtypes = [
        ctypes.POINTER(Blob), ctypes.c_void_p, ctypes.POINTER(Blob),
        ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(Blob),
    ]
    decrypt.restype = wintypes.BOOL
    # No UI prompts and no machine-scope fallback.
    if not decrypt(ctypes.byref(incoming), None, ctypes.byref(additional),
                   None, None, 1, ctypes.byref(output)):
        raise ctypes.WinError(ctypes.get_last_error())
    free = ctypes.WinDLL("kernel32", use_last_error=True).LocalFree
    free.argtypes = [ctypes.c_void_p]
    free.restype = ctypes.c_void_p
    try:
        assert 0 < output.size <= 65536
        return ctypes.string_at(output.data, output.size)
    finally:
        if output.data:
            ctypes.memset(output.data, 0, output.size)
            free(output.data)


def snapshot(profile):
    assert {p.name for p in profile.iterdir()} == {"device.json", "runtime.lock"}
    return (profile / "device.json").read_bytes()


def check_negative(binary, cwd, env, profile, original, other, key):
    document = profile / "device.json"
    data = json.loads(original)
    protected = bytearray(base64.b64decode(data["private_key_base64"]))
    protected[-1] ^= 1
    mutations = (
        {"version": 999},
        {"server": "wss://different.invalid/device/v1/connect"},
        {"device_uuid": str(uuid.uuid4())},
        {"private_key_base64": "not-base64!"},
        {"private_key_base64": base64.b64encode(key).decode()},
        {"private_key_base64": base64.b64encode(protected).decode()},
        {"private_key_base64": other["private_key_base64"]},
        {"csr_base64": other["csr_base64"]},
        {"unexpected_field": True},
    )
    for change in mutations:
        raw = json.dumps(data | change).encode()
        document.write_bytes(raw)
        run(binary, cwd, env, "--init", "--portable", succeeds=False)
        assert document.read_bytes() == raw
    for raw in (b"{", b" " * (128 * 1024 + 1)):
        document.write_bytes(raw)
        run(binary, cwd, env, "--init", "--portable", succeeds=False)
        assert document.read_bytes() == raw
    document.write_bytes(original)
    with (profile / "runtime.lock").open("r+b") as lock:
        msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        try:
            run(binary, cwd, env, "--init", "--portable",
                succeeds=False, expected="ResourceExhausted")
        finally:
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_UNLCK, 1)
    run(binary, cwd, env, "--init", "--portable")
    assert snapshot(profile) == original
    print("PASS DPAPI binding, tampered/foreign ciphertext, plaintext rejection, CSR and cross-process lock")


def check_migration(binary, cwd, env, root, data, key):
    # Recreate the historical split profile with the original synthetic PEM.
    # No real user credentials are accessed or printed.
    legacy = root / "legacy"
    legacy.mkdir()
    (legacy / "device.env").write_text(
        f"RDC_SERVER={data['server']}\nRDC_DEVICE_UUID={data['device_uuid']}\n",
        encoding="utf-8",
    )
    (legacy / "device.key").write_bytes(key)
    (legacy / "files").mkdir()
    (legacy / "files" / "keep.bin").write_bytes(b"fixture\x00\xff")
    run(binary, cwd, env, "--init", "--data-dir", legacy,
        expected="Migrated native identity")
    migrated = json.loads((legacy / "device.json").read_bytes())
    assert migrated["device_uuid"] == data["device_uuid"]
    assert migrated["server"] == data["server"]
    assert migrated["legacy_provisioned"] is True
    assert migrated["file_root"] == "files"
    assert unprotect(migrated) == key
    assert not any((legacy / name).exists() for name in ("device.env", "device.key", "device.csr"))
    assert (legacy / "files" / "keep.bin").read_bytes() == b"fixture\x00\xff"
    original = (legacy / "device.json").read_bytes()
    run(binary, cwd, env, "--init", "--data-dir", legacy)
    assert (legacy / "device.json").read_bytes() == original
    print("PASS plaintext legacy migration encrypts same private key with user-scope DPAPI and preserves files")


def main():
    if len(sys.argv) != 2 or sys.platform != "win32":
        raise SystemExit("usage on Windows: test-client-windows-native.py BINARY")
    source = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rdc-native-windows-") as directory:
        root = Path(directory)
        portable, installed, work = (root / name for name in ("portable", "installed", "work"))
        for path in (portable, installed, work):
            path.mkdir()
        binary = portable / "rdc-client.exe"
        shutil.copy2(source, binary)
        shutil.copy2(source, installed / "rdc-client.exe")
        env = os.environ | {
            "LOCALAPPDATA": str(root / "localappdata"),
            "PATH": str(installed) + os.pathsep + os.environ.get("PATH", ""),
        }
        assert "terminal=ok binary=ok http_proxy=off" in run(binary, work, env, "--self-check").stdout
        for arguments in ((), ("--disable-tls-verification",), ("--enable-http-proxy",)):
            run(binary, work, env, *arguments, succeeds=False)
        info = json.loads(run(binary, work, env, "--info").stdout)
        assert info["os"] == "windows" and info["binary_architecture"] and info["memory_bytes"] > 0
        assert not (portable / "rdc-data").exists() and not (root / "localappdata").exists()
        run(binary, work, env, "--init", "--portable", "--server", ORIGIN, expected="generated P-256")
        profile = portable / "rdc-data"
        original = snapshot(profile)
        data = json.loads(original)
        key = unprotect(data)
        assert key.startswith(b"-----BEGIN PRIVATE KEY-----")
        run(binary, work, env, "--init", "--portable")
        assert snapshot(profile) == original
        resolved = shutil.which("rdc-client.exe", path=env["PATH"])
        assert resolved and Path(resolved).samefile(installed / "rdc-client.exe")
        run(resolved, work, env, "--init", "--server", ORIGIN)
        user_profile = root / "localappdata" / "rdc-client"
        other_bytes = snapshot(user_profile)
        other = json.loads(other_bytes)
        assert other["device_uuid"] != data["device_uuid"]
        assert unprotect(other) != key
        run(resolved, work, env, "--init")
        assert snapshot(user_profile) == other_bytes
        print("PASS independent native portable and installed JSON profiles, DPAPI roundtrip and stable identities")
        check_negative(binary, work, env, profile, original, other, key)
        check_migration(binary, work, env, root, data, key)
    print("ALL NATIVE WINDOWS PROFILE CHECKS PASSED")


if __name__ == "__main__":
    main()
