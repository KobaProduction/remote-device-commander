#!/usr/bin/env python3
"""Flatten a verified candidate and its permanently signed APKs into release assets."""
import argparse
import hashlib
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
KEY = "rdc-alpine-apk-release.rsa.pub"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verified_tree(root):
    require(root.is_dir() and not root.is_symlink(), "Invalid artifact directory")
    actual = set()
    for path in root.rglob("*"):
        require(not path.is_symlink(), f"Linked artifact: {path}")
        if path.is_file():
            actual.add(path.relative_to(root).as_posix())
        else:
            require(path.is_dir(), f"Non-regular artifact: {path}")
    sums = {}
    for line in (root / "SHA256SUMS").read_text().splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9._/-]+)", line)
        require(match is not None, "Invalid checksum entry")
        checksum, name = match.groups()
        require(name != "SHA256SUMS" and name in actual and name not in sums,
                f"Unexpected checksum entry: {name}")
        require(digest(root / name) == checksum, f"Corrupted artifact: {name}")
        sums[name] = checksum
    require(set(sums) == actual - {"SHA256SUMS"}, "Incomplete artifact checksums")
    return sums


def metadata(path):
    result = {}
    for line in path.read_text().splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            require(key not in result, f"Duplicate metadata: {key}")
            result[key] = value
    return result


def prepare(candidate, signed, destination, commit, fingerprint, stable_version=None):
    candidate_sums = verified_tree(candidate)
    signed_sums = verified_tree(signed) if signed is not None else {}
    catalog = json.loads((candidate / "catalog.json").read_text())
    version = catalog["version"]
    require(re.fullmatch(r"[0-9a-f]{40}", commit), "Invalid commit")
    require(re.fullmatch(r"[0-9a-f]{64}", fingerprint), "Invalid signing fingerprint")
    require(catalog["schema"] == 1 and catalog["channel"] == "candidate" and
            catalog["commit"] == commit and catalog["release_signature"] is None and
            re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+\+" + commit[:12], version),
            "Wrong candidate identity")
    if signed is not None:
        signing = metadata(signed / "signing-info")
        evidence = metadata(signed / "verification-info")
        require(signing.get("commit") == commit and signing.get("version") == version and
                signing.get("public_key_sha256") == fingerprint,
                "Signed APKs do not match candidate or pinned key")
        for field in ("signature_verification", "unknown_key_rejection",
                      "installed_payload_identity", "install_self_check_remove"):
            require(evidence.get(field) == "passed", f"Missing signing acceptance: {field}")
    channel = "nightly"
    if stable_version is not None:
        require(re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", stable_version)
                and version == stable_version + "+" + commit[:12], "Wrong stable version")
        require(signed is not None, "Stable requires permanently signed APKs")
        channel = "stable"
    prefix = channel + "-" + version.replace("+", "-") + "-"
    entries = catalog["targets"]
    require(len(entries) == len(TARGETS) and
            {entry["target"] for entry in entries} == set(TARGETS), "Wrong target set")
    expected_signed = {KEY, "signing-info", "verification-info"}
    for target, suffixes in TARGETS.items():
        if ".apk" in suffixes:
            name = "rdc-client-" + target
            expected_signed.update({f"{target}/{name}.apk", f"{target}/{name}.apk-info"})
    if signed is not None:
        require(set(signed_sums) == expected_signed, "Unexpected signed artifact set")
    require(not destination.exists(), "Release destination already exists")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        out = Path(temp) / "nightly"
        out.mkdir()
        if signed is not None:
            for filename in (KEY, "signing-info", "verification-info"):
                shutil.copyfile(signed / filename, out / (prefix + filename))
        for entry in entries:
            target = entry["target"]
            name = "rdc-client-" + target
            expected = {name + suffix for suffix in TARGETS[target]}
            require(len(entry["files"]) == len(expected) and
                    {file["name"] for file in entry["files"]} == expected,
                    f"Wrong payload set: {target}")
            for file in entry["files"]:
                filename = file["name"]
                path = f"{target}/{filename}"
                require(file["path"] == path and candidate_sums.get(path) == file["sha256"]
                        and (candidate / path).stat().st_size == file["size_bytes"],
                        f"Invalid catalog entry: {path}")
                # Never distribute the ephemeral CI-signed APK. Other verified
                # native payloads do not depend on the Alpine signing key.
                if filename.endswith(".apk") and signed is None:
                    continue
                source = signed / path if filename.endswith(".apk") else candidate / path
                asset = out / (prefix + filename)
                shutil.copyfile(source, asset)
                file.update(path=asset.name, sha256=digest(asset),
                            size_bytes=asset.stat().st_size)
                if filename.endswith(".apk"):
                    info = filename + "-info"
                    shutil.copyfile(signed / target / info, out / (prefix + info))
            for suffix in (".manifest", ".build-info"):
                filename = name + suffix
                require(f"{target}/{filename}" in candidate_sums, "Missing build evidence")
                shutil.copyfile(candidate / target / filename, out / (prefix + filename))
            entry["build_info"] = prefix + name + ".build-info"
            entry["checksums"] = prefix + "SHA256SUMS"
            entry["files"] = [file for file in entry["files"]
                              if signed is not None or not file["name"].endswith(".apk")]
            entry["apk_public_key"] = (
                prefix + KEY if signed is not None and ".apk" in TARGETS[target] else None)
        catalog.update(channel=channel,
                       alpine_signing_key_sha256=fingerprint if signed is not None else None,
                       alpine_packages="signed" if signed is not None else "withheld")
        (out / (prefix + "catalog.json")).write_text(json.dumps(catalog, indent=2) + "\n")
        (out / (prefix + "SHA256SUMS")).write_text("".join(
            f"{digest(path)}  {path.name}\n" for path in sorted(out.iterdir())))
        out.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("candidate", "signed", "destination"):
        parser.add_argument(name, type=Path)
    parser.add_argument("commit")
    parser.add_argument("fingerprint")
    parser.add_argument("--without-apk", action="store_true",
                        help="Omit APKs when protected signing did not succeed")
    parser.add_argument("--stable-version")
    args = vars(parser.parse_args())
    if args.pop("without_apk"):
        args["signed"] = None
    prepare(**args)
