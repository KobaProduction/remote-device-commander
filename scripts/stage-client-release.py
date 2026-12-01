#!/usr/bin/env python3
"""Stage a complete verified CI candidate set, without signing or publishing."""
import argparse
import hashlib
import html
import json
from pathlib import Path
import re
import shutil
import tempfile

TARGETS = {
    "x86_64-unknown-linux-musl": ("", ".deb", ".rpm", ".apk"),
    "aarch64-unknown-linux-musl": ("", ".deb", ".rpm", ".apk"),
    "armv7-unknown-linux-musleabihf": ("", ".deb", ".apk"),
    "x86_64-pc-windows-msvc": (".exe", ".msi"),
    "aarch64-pc-windows-msvc": (".exe", ".msi"),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def metadata(path):
    result = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            require(key not in result, f"duplicate metadata {key}: {path}")
            result[key] = value
    return result


def verified_checksums(directory, name, expected):
    require(directory.is_dir() and not directory.is_symlink(),
            f"missing candidate: {directory.name}")
    actual = {p.name for p in directory.iterdir()}
    require(actual == expected | {name + ".sha256"},
            f"unexpected or missing files in {directory.name}: {actual ^ (expected | {name + '.sha256'})}")
    for path in directory.iterdir():
        require(path.is_file() and not path.is_symlink(), f"not a regular file: {path}")
    checksums = {}
    for line in (directory / (name + ".sha256")).read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9._-]+)", line)
        require(match is not None, f"invalid SHA-256 entry in {directory.name}")
        checksum, filename = match.groups()
        require(filename in expected and filename not in checksums,
                f"unexpected or duplicate checksum: {filename}")
        require(digest(directory / filename) == checksum,
                f"checksum mismatch: {directory.name}/{filename}")
        checksums[filename] = checksum
    require(set(checksums) == expected, f"incomplete checksums in {directory.name}")
    return checksums


def check_evidence(target, info):
    require(info.get("features") == "wss,http-proxy", f"wrong features: {target}")
    if target.endswith("-msvc"):
        require(info.get("native_self_check") == "passed" and
                info.get("native_msi_install_upgrade_path_remove") == "passed",
                f"missing native MSI acceptance: {target}")
        return "native"
    execution = "emulated" if target.startswith("armv7-") else "native"
    required = {
        "execution": execution,
        "target_tests": "passed",
        "target_self_check": "passed",
        "deb_install_upgrade_repeat_remove": "passed",
        "apk_install_upgrade_repeat_remove": "passed",
        "apk_signing": "ephemeral_ci_only",
        "booted_service_runtime": "not_run",
    }
    if execution == "native":
        required["rpm_payload_identity"] = "passed"
        required["rpm_install_upgrade_repeat_remove"] = "fedora44_container_passed"
    else:
        required["rpm"] = "not_built_no_supported_fedora44_armv7"
    for key, value in required.items():
        require(info.get(key) == value, f"missing {key} evidence: {target}")
    return execution


def stage_target(source, stage, target, suffixes, commit, version):
    name = "rdc-client-" + target
    directory = source / f"{name}-{commit}"
    payloads = {name + suffix for suffix in suffixes}
    expected = payloads | {name + ".manifest", name + ".build-info"}
    if ".apk" in suffixes:
        expected |= {name + ".apk-info", "rdc-candidate.rsa.pub"}
    checksums = verified_checksums(directory, name, expected)
    manifest = metadata(directory / (name + ".manifest"))
    info = metadata(directory / (name + ".build-info"))
    candidate_version = manifest.get("version", "")
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+\+" + commit[:12], candidate_version),
            f"incorrect candidate version: {target}")
    require(version is None or candidate_version == version, "inconsistent release versions")
    require(manifest.get("target") == target and info.get("commit") == commit,
            f"wrong target or commit: {target}")
    abi = "windows-msvc" if target.endswith("-msvc") else "static-musl"
    require(manifest.get("abi") == abi, f"incorrect ABI: {target}")
    execution = check_evidence(target, info)
    require(info.get("package_upgrade_fixture") == "same_executable_lower_version",
            f"incorrect upgrade evidence: {target}")
    output = stage / target
    output.mkdir()
    for filename in sorted(expected | {name + ".sha256"}):
        shutil.copyfile(directory / filename, output / filename)
        if filename == name:
            (output / filename).chmod(0o755)
    files = [
        {"name": filename, "path": f"{target}/{filename}",
         "size_bytes": (directory / filename).stat().st_size,
         "sha256": checksums[filename]}
        for filename in sorted(payloads)
    ]
    return candidate_version, {
        "target": target, "abi": abi, "execution": execution, "files": files,
        "checksums": f"{target}/{name}.sha256",
        "build_info": f"{target}/{name}.build-info",
        "apk_public_key": f"{target}/rdc-candidate.rsa.pub" if ".apk" in suffixes else None,
    }


def render_index(catalog):
    parts = [
        '<!doctype html><html lang="en"><meta charset="utf-8">',
        '<meta name="viewport" content="width=device-width, initial-scale=1">',
        '<title>RDC client candidates</title>',
        '<h1>Remote Device Commander client candidates</h1>',
        f'<p>Version: {html.escape(catalog["version"])}</p>',
        '<p>Verified CI candidates, not signed public releases. ARMv7 is emulated; '
        'APK keys are candidate-only. Runtime enrollment is separate.</p>',
        '<p>For a downloaded Linux ELF, set its executable bit before running it. '
        'Installers are separate packages and never auto-enroll a device.</p>',
        '<p><a href="catalog.json">Manifest</a> | <a href="SHA256SUMS">SHA-256 sums</a></p>',
    ]
    for target in catalog["targets"]:
        parts.append(f'<h2>{html.escape(target["target"])} ({target["execution"]})</h2><ul>')
        for file in target["files"]:
            parts.append(f'<li><a download href="{html.escape(file["path"])}">'
                         f'{html.escape(file["name"])}</a> ({file["size_bytes"]:,} bytes)</li>')
        parts.append(f'<li><a href="{target["checksums"]}">Checksums</a> | '
                     f'<a href="{target["build_info"]}">Build evidence</a></li>')
        if target["apk_public_key"]:
            parts.append(f'<li><a download href="{target["apk_public_key"]}">Candidate APK public key</a></li>')
        parts.append('</ul>')
    parts.append('</html>')
    return "\n".join(parts) + "\n"


def stage_release(source, destination, commit):
    require(re.fullmatch(r"[0-9a-f]{40}", commit), "expected exact full commit SHA")
    require(not destination.exists() and not destination.is_symlink(), "destination already exists")
    expected = {f"rdc-client-{target}-{commit}" for target in TARGETS}
    require({p.name for p in source.iterdir()} == expected, "candidate target set is incomplete or unexpected")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".rdc-release-", dir=destination.parent) as temp:
        stage = Path(temp) / "bundle"
        stage.mkdir()
        catalog = {"schema": 1, "channel": "candidate", "commit": commit,
                   "version": None, "release_signature": None, "targets": []}
        for target, suffixes in TARGETS.items():
            version, entry = stage_target(source, stage, target, suffixes, commit, catalog["version"])
            catalog["version"] = version
            catalog["targets"].append(entry)
        (stage / "catalog.json").write_text(json.dumps(catalog, indent=2) + "\n", encoding="utf-8")
        (stage / "index.html").write_text(render_index(catalog), encoding="utf-8")
        sums = [f"{digest(path)}  {path.relative_to(stage).as_posix()}"
                for path in sorted(stage.rglob("*")) if path.is_file()]
        (stage / "SHA256SUMS").write_text("\n".join(sums) + "\n", encoding="utf-8")
        stage.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    parser.add_argument("commit")
    args = parser.parse_args()
    stage_release(args.source, args.destination, args.commit)
