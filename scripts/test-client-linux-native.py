#!/usr/bin/env python3
"""Linux executable acceptance, native or explicitly emulated; disposable offline state."""
import base64
import fcntl
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

ORIGIN = "https://fixture.invalid"


def run(binary, cwd, env, *args, succeeds=True, expected=None):
    runner = env.get("RDC_LINUX_TEST_RUNNER")
    command = [str(binary), *map(str, args)]
    if runner:
        resolved = shutil.which(str(binary), path=env["PATH"])
        if resolved is None:
            raise AssertionError("executable not found in fixture PATH")
        command = [runner, str(Path(resolved).resolve(strict=True)), *map(str, args)]
    result = subprocess.run(
        command, cwd=cwd, env=env,
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15,
    )
    expected_exit = 0 if succeeds else 1
    label = args[0] if args else "<no arguments>"
    if result.returncode != expected_exit:
        raise AssertionError(f"unexpected exit {result.returncode} for {label}, expected {expected_exit}")
    if expected is not None and expected not in result.stderr:
        raise AssertionError(f"missing expected diagnostic for {label}")
    return result


def mode(path):
    return stat.S_IMODE(path.stat().st_mode)


def save(path, data):
    path.write_bytes(data)
    path.chmod(0o600)


def snapshot(profile):
    document = profile / "device.json"
    assert mode(profile) == 0o700 and mode(document) == 0o600
    assert set(p.name for p in profile.iterdir()) == {"device.json", "runtime.lock"}
    return document.read_bytes()


def legacy(directory, data, csr):
    directory.mkdir(mode=0o700)
    save(directory / "device.env", (
        "RDC_SERVER=" + data["server"] + "\nRDC_DEVICE_UUID=" + data["device_uuid"] + "\n"
    ).encode())
    save(directory / "device.key", base64.b64decode(data["private_key_base64"]))
    save(directory / "device.csr", csr)
    (directory / "files").mkdir(mode=0o700)
    (directory / "files" / "keep.txt").write_text("user-owned fixture")


def check_migration(binary, work, env, data, root):
    csr = base64.b64decode(data["csr_base64"])
    migrated = root / "legacy"
    legacy(migrated, data, csr)
    run(binary, work, env, "--init", "--data-dir", migrated, expected="Migrated native identity")
    result = json.loads((migrated / "device.json").read_bytes())
    for name in ("server", "device_uuid", "private_key_base64", "csr_base64"):
        assert result[name] == data[name]
    assert result["file_root"] == "files"
    assert (migrated / "files" / "keep.txt").read_text() == "user-owned fixture"
    assert not any((migrated / name).exists() for name in ("device.env", "device.key", "device.csr"))
    broken = root / "broken-legacy"
    legacy(broken, data, b"bad CSR fixture")
    before = {name: (broken / name).read_bytes() for name in ("device.env", "device.key", "device.csr")}
    run(binary, work, env, "--init", "--data-dir", broken, succeeds=False)
    assert not (broken / "device.json").exists()
    assert all((broken / name).read_bytes() == value for name, value in before.items())
    print("PASS native legacy migration; invalid CSR preserves original identity and user files")


def check_negative(binary, work, env, profile, original, other):
    document = profile / "device.json"
    data = json.loads(original)
    mutations = (
        {"version": 999},
        {"server": "http://fixture.invalid"},
        {"device_uuid": "00000000-0000-0000-0000-000000000000"},
        {"private_key_base64": "not-base64!"},
        {"csr_base64": other["csr_base64"]},
        {"csr_base64": base64.b64encode(b"invalid request").decode()},
        {"unexpected_field": True},
    )
    for change in mutations:
        raw = json.dumps(data | change).encode()
        save(document, raw)
        run(binary, work, env, "--init", "--portable", succeeds=False)
        assert document.read_bytes() == raw
    for raw in (b"{", b" " * (128 * 1024 + 1)):
        save(document, raw)
        run(binary, work, env, "--init", "--portable", succeeds=False)
        assert document.read_bytes() == raw
    save(document, original)
    document.chmod(0o644)
    run(binary, work, env, "--init", "--portable", succeeds=False, expected="Unauthenticated")
    document.chmod(0o600)
    with (profile / "runtime.lock").open("r+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        run(binary, work, env, "--init", "--portable", succeeds=False, expected="ResourceExhausted")
    moved = profile / "owned-original"
    document.rename(moved)
    document.symlink_to(moved.name)
    run(binary, work, env, "--init", "--portable", succeeds=False)
    assert moved.read_bytes() == original
    document.unlink()
    moved.rename(document)
    run(binary, work, env, "--init", "--portable")
    assert snapshot(profile) == original
    print("PASS malformed/oversize JSON, wrong key CSR, permissions, symlink and cross-process lock rejection")


def service_arguments(state, config):
    return (
        "--data-dir", state,
        "--config", state / "device.json",
        "--legacy-config", config,
        "--file-root", state / "files",
    )


def check_service_profiles(binary, env, data, root):
    # The package creates the dedicated account's empty state/work dirs;
    # neither installation nor a daemon start may generate credentials.
    state = root / "service-state"
    state.mkdir(mode=0o700)
    files = state / "files"
    files.mkdir(mode=0o700)
    external = root / "etc-service"
    external.mkdir(mode=0o700)
    config = external / "device.env"
    args = service_arguments(state, config)
    run(binary, files, env, "--init", *args, succeeds=False)
    assert not (state / "device.json").exists()
    run(binary, files, env, "--init", "--data-dir", state,
        "--file-root", files, "--server", ORIGIN, expected="generated P-256")
    document = state / "device.json"
    original = document.read_bytes()
    assert mode(document) == 0o600
    assert json.loads(original)["file_root"] == str(files)
    run(binary, files, env, "--init", *args, expected="Working directory: " + str(files))
    assert document.read_bytes() == original
    assert not any((state / name).exists() for name in ("device.env", "device.key", "device.csr"))

    # Simulate the original split Linux service layout with an external
    # administrator-owned configuration and no CSR on the device.
    old = root / "legacy-service"
    legacy(old, data, base64.b64decode(data["csr_base64"]))
    (old / "device.csr").unlink()
    (old / "device.env").rename(config)
    config_before = config.read_bytes()
    old_args = service_arguments(old, config)
    run(binary, old / "files", env, "--init", *old_args, expected="Migrated")
    migrated = old / "device.json"
    content = migrated.read_bytes()
    parsed = json.loads(content)
    for name in ("server", "device_uuid", "private_key_base64"):
        assert parsed[name] == data[name]
    assert parsed["legacy_provisioned"] is True
    assert (old / "files" / "keep.txt").read_text() == "user-owned fixture"
    assert not (old / "device.key").exists()
    assert config.read_bytes() == config_before
    # Once JSON exists, a stale/unreadable external legacy config is not
    # an authority source; malformed JSON must never fall back to it.
    save(config, b"stale legacy fixture")
    run(binary, old / "files", env, "--init", *old_args)
    assert migrated.read_bytes() == content
    save(migrated, b"{")
    run(binary, old / "files", env, "--init", *old_args, succeeds=False)
    assert migrated.read_bytes() == b"{"
    save(migrated, content)
    run(binary, old / "files", env, "--init", *old_args)
    # A nonempty work directory without an identity is not a virgin install.
    lost = root / "lost-service"
    (lost / "files").mkdir(parents=True, mode=0o700)
    lost.chmod(0o700)
    (lost / "files" / "keep.txt").write_text("must not disappear")
    run(binary, lost / "files", env, "--init", "--data-dir", lost,
        "--file-root", lost / "files", "--server", ORIGIN, succeeds=False)
    assert not (lost / "device.json").exists()
    assert (lost / "files" / "keep.txt").read_text() == "must not disappear"
    print("PASS service precreated directories, native JSON startup, legacy service migration and fail-closed recovery")


def main():
    if len(sys.argv) not in (2, 3) or sys.platform != "linux":
        raise SystemExit("usage on Linux: test-client-linux-native.py BINARY [EMULATOR]")
    source = Path(sys.argv[1]).resolve(strict=True)
    runner = str(Path(sys.argv[2]).resolve(strict=True)) if len(sys.argv) == 3 else None
    if runner and not os.access(runner, os.X_OK):
        raise SystemExit("emulator is not executable")
    print("Execution: emulated via " + runner if runner else "Execution: native", flush=True)
    with tempfile.TemporaryDirectory(prefix="rdc-native-linux-") as directory:
        root = Path(directory)
        portable = root / "portable"
        portable.mkdir()
        work = root / "work"
        work.mkdir()
        binary = portable / "rdc-client"
        shutil.copy2(source, binary)
        env = os.environ | {"XDG_DATA_HOME": str(root / "xdg"), "PATH": str(source.parent) + os.pathsep + os.environ.get("PATH", "")}
        env.pop("RDC_LINUX_TEST_RUNNER", None)
        if runner:
            env["RDC_LINUX_TEST_RUNNER"] = runner
        assert "terminal=ok binary=ok http_proxy=off" in run(binary, work, env, "--self-check").stdout
        for arguments in ((), ("--disable-tls-verification",), ("--enable-http-proxy",)):
            run(binary, work, env, *arguments, succeeds=False)
        info = json.loads(run(binary, work, env, "--info").stdout)
        assert info["os"] == "linux" and info["binary_architecture"] and info["memory_bytes"] > 0
        assert not (portable / "rdc-data").exists() and not (root / "xdg").exists()
        run(binary, work, env, "--init", "--portable", "--server", ORIGIN, expected="generated P-256")
        profile = portable / "rdc-data"
        original = snapshot(profile)
        run(binary, work, env, "--init", "--portable", expected="Working directory: " + str(work))
        assert snapshot(profile) == original
        run(binary, work, env, "--init", "--portable", "--server", "https://different.invalid", succeeds=False)
        assert snapshot(profile) == original
        installed = run("rdc-client", work, env, "--init", "--server", ORIGIN, expected="generated P-256")
        assert "Working directory: " + str(work) in installed.stderr
        installed_profile = root / "xdg" / "rdc-client"
        installed_bytes = snapshot(installed_profile)
        run("rdc-client", work, env, "--init")
        assert snapshot(installed_profile) == installed_bytes
        data = json.loads(original)
        other = json.loads(installed_bytes)
        assert other["device_uuid"] != data["device_uuid"]
        print("PASS portable and PATH-installed initialization, stable UUID/key and independent profiles")
        check_negative(binary, work, env, profile, original, other)
        check_migration(binary, work, env, data, root)
        check_service_profiles(binary, env, data, root)
    print("ALL EMULATED LINUX PROFILE CHECKS PASSED" if runner else "ALL NATIVE LINUX PROFILE CHECKS PASSED")


if __name__ == "__main__":
    main()
