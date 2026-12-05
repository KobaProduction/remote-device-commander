#!/usr/bin/env python3
"""Compute an installer-compatible, increasing nightly version."""
import re
import sys
import tomllib
from pathlib import Path


def nightly_version(base, number, commit):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", base):
        raise ValueError("Expected numeric Cargo workspace version")
    if not re.fullmatch(r"[0-9a-f]{40}", commit) or number < 1:
        raise ValueError("Expected full commit and positive build number")
    major, minor, patch = map(int, base.split("."))
    patch += number
    if major > 255 or minor > 255 or patch > 65535:
        raise ValueError("Nightly version exceeds MSI field limits; advance version series")
    return f"{major}.{minor}.{patch}+{commit[:12]}"


def stable_version(version, commit):
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", version):
        raise ValueError("Stable requires an explicit numeric version")
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("Expected full commit")
    major, minor, patch = map(int, version.split("."))
    if major > 255 or minor > 255 or patch > 65535:
        raise ValueError("Stable version exceeds MSI field limits")
    return f"{version}+{commit[:12]}"


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[1]
    with (root / "services/client/Cargo.toml").open("rb") as stream:
        base = tomllib.load(stream)["workspace"]["package"]["version"]
    stable = sys.argv[3] if len(sys.argv) > 3 else ""
    if stable:
        print(stable_version(stable, sys.argv[2]))
    else:
        print(nightly_version(base, int(sys.argv[1]), sys.argv[2]))
