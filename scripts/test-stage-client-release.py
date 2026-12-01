#!/usr/bin/env python3
"""Isolated positive/negative candidate staging fixtures."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("stage_client_release", Path(__file__).with_name("stage-client-release.py"))
stage = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(stage)
COMMIT = "a" * 40


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.source = self.root / "source"
        self.source.mkdir()
        self.destination = self.root / "release"
        for target, suffixes in stage.TARGETS.items():
            name = "rdc-client-" + target
            folder = self.source / f"{name}-{COMMIT}"
            folder.mkdir()
            for suffix in suffixes:
                (folder / (name + suffix)).write_bytes(b"synthetic fixture")
            windows = target.endswith("-msvc")
            abi = "windows-msvc" if windows else "static-musl"
            (folder / (name + ".manifest")).write_text(
                f"version=0.1.0+{COMMIT[:12]}\ntarget={target}\nabi={abi}\n")
            info = [
                "commit=" + COMMIT, "features=wss,http-proxy",
                "package_upgrade_fixture=same_executable_lower_version",
            ]
            if windows:
                info.extend(["native_self_check=passed", "native_msi_install_upgrade_path_remove=passed"])
            else:
                info.extend([
                    "target_tests=passed", "target_self_check=passed",
                    "deb_install_upgrade_repeat_remove=passed",
                    "apk_install_upgrade_repeat_remove=passed",
                    "apk_signing=ephemeral_ci_only", "booted_service_runtime=not_run",
                ])
                if target.startswith("armv7-"):
                    info.extend(["execution=emulated", "rpm=not_built_no_supported_fedora44_armv7"])
                else:
                    info.extend(["execution=native", "rpm_payload_identity=passed",
                                 "rpm_install_upgrade_repeat_remove=fedora44_container_passed"])
                (folder / (name + ".apk-info")).write_text("apk_version=0.1.0-r0\n")
                (folder / "rdc-candidate.rsa.pub").write_text("synthetic public key fixture\n")
            (folder / (name + ".build-info")).write_text("\n".join(info) + "\n")
            self.rehash(folder, name)

    def rehash(self, folder, name):
        sums = "\n".join(f"{stage.digest(path)}  {path.name}"
                         for path in sorted(folder.iterdir()) if not path.name.endswith(".sha256"))
        (folder / (name + ".sha256")).write_text(sums + "\n")

    def first(self):
        target = next(iter(stage.TARGETS))
        name = "rdc-client-" + target
        return self.source / f"{name}-{COMMIT}", name

    def reject(self):
        with self.assertRaises(ValueError):
            stage.stage_release(self.source, self.destination, COMMIT)
        self.assertFalse(self.destination.exists())

    def test_complete_bundle(self):
        stage.stage_release(self.source, self.destination, COMMIT)
        catalog = json.loads((self.destination / "catalog.json").read_text())
        self.assertEqual(len(catalog["targets"]), 5)
        self.assertEqual(sum(len(x["files"]) for x in catalog["targets"]), 15)
        self.assertEqual(catalog["channel"], "candidate")
        self.assertIsNone(catalog["release_signature"])
        for line in (self.destination / "SHA256SUMS").read_text().splitlines():
            checksum, name = line.split("  ", 1)
            self.assertEqual(stage.digest(self.destination / name), checksum)

    def test_corrupted_payload(self):
        folder, name = self.first()
        (folder / name).write_bytes(b"changed")
        self.reject()

    def test_missing_target(self):
        folder, _ = self.first()
        folder.rename(self.root / "missing")
        self.reject()

    def test_unlisted_file(self):
        folder, _ = self.first()
        (folder / "unlisted.bin").write_bytes(b"unexpected")
        self.reject()

    def test_wrong_commit_even_if_hashes_match(self):
        folder, name = self.first()
        path = folder / (name + ".build-info")
        path.write_text(path.read_text().replace(COMMIT, "b" * 40))
        self.rehash(folder, name)
        self.reject()

    def test_failed_acceptance_even_if_hashes_match(self):
        folder, name = self.first()
        path = folder / (name + ".build-info")
        path.write_text(path.read_text().replace("apk_install_upgrade_repeat_remove=passed",
                                                 "apk_install_upgrade_repeat_remove=failed"))
        self.rehash(folder, name)
        self.reject()

    def test_existing_destination_not_overwritten(self):
        self.destination.mkdir()
        marker = self.destination / "marker"
        marker.write_text("unchanged")
        with self.assertRaises(ValueError):
            stage.stage_release(self.source, self.destination, COMMIT)
        self.assertEqual(marker.read_text(), "unchanged")


if __name__ == "__main__":
    unittest.main()
