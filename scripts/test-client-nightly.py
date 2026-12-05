#!/usr/bin/env python3
"""Nightly distribution fixtures: verify staging and the actual portable launcher."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "a" * 40
FINGERPRINT = "b" * 64
PREFIX = "nightly-0.1.0-" + COMMIT[:12]


def module(filename):
    spec = importlib.util.spec_from_file_location(filename, ROOT / "scripts" / filename)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


stage_tests = module("test-stage-client-release.py")
nightly = module("prepare-client-nightly.py")
versioning = module("client-nightly-version.py")


def rehash(root):
    paths = sorted(p for p in root.rglob("*") if p.is_file() and p.name != "SHA256SUMS")
    (root / "SHA256SUMS").write_text("".join(
        f"{nightly.digest(path)}  {path.relative_to(root).as_posix()}\n" for path in paths))


class NightlyTests(unittest.TestCase):
    def setUp(self):
        fixture = stage_tests.ReleaseTests()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        self.root = fixture.root
        self.candidate = fixture.destination
        stage_tests.stage.stage_release(fixture.source, self.candidate, COMMIT)
        self.signed = self.root / "signed"
        self.signed.mkdir()
        (self.signed / nightly.KEY).write_text("synthetic public key")
        (self.signed / "signing-info").write_text(
            f"commit={COMMIT}\nversion=0.1.0+{COMMIT[:12]}\npublic_key_sha256={FINGERPRINT}\n")
        (self.signed / "verification-info").write_text(
            "signature_verification=passed\nunknown_key_rejection=passed\n"
            "installed_payload_identity=passed\ninstall_self_check_remove=passed\n")
        for target, suffixes in nightly.TARGETS.items():
            if ".apk" in suffixes:
                path = self.signed / target
                path.mkdir()
                (path / f"rdc-client-{target}.apk").write_bytes(b"signed fixture")
                (path / f"rdc-client-{target}.apk-info").write_text("apk_version=0.1.0-r0\n")
        rehash(self.signed)
        self.output = self.root / "nightly"

    def prepare(self):
        nightly.prepare(self.candidate, self.signed, self.output, COMMIT, FINGERPRINT)

    def test_complete_flat_release(self):
        self.prepare()
        catalog = json.loads((self.output / f"{PREFIX}-catalog.json").read_text())
        self.assertEqual(catalog["channel"], "nightly")
        self.assertEqual(len(catalog["targets"]), 5)
        self.assertEqual(sum(len(x["files"]) for x in catalog["targets"]), 15)
        self.assertTrue(all(path.name.startswith(PREFIX + "-") for path in self.output.iterdir()))
        for entry in catalog["targets"]:
            for file in entry["files"]:
                asset = self.output / file["path"]
                self.assertEqual(nightly.digest(asset), file["sha256"])
                if file["name"].endswith(".apk"):
                    self.assertEqual(asset.read_bytes(), b"signed fixture")
            if entry["apk_public_key"]:
                self.assertEqual((self.output / entry["apk_public_key"]).read_text(),
                                 "synthetic public key")
        self.assertFalse(any("rdc-candidate.rsa" in p.name for p in self.output.iterdir()))
        subprocess.run(["sha256sum", "-c", f"{PREFIX}-SHA256SUMS"],
                       cwd=self.output, check=True, stdout=subprocess.DEVNULL)

    def test_portable_and_installers_without_alpine_signature(self):
        nightly.prepare(self.candidate, None, self.output, COMMIT, FINGERPRINT)
        catalog = json.loads((self.output / f"{PREFIX}-catalog.json").read_text())
        self.assertEqual(catalog["alpine_packages"], "withheld")
        self.assertIsNone(catalog["alpine_signing_key_sha256"])
        self.assertEqual(len(catalog["targets"]), 5)
        self.assertEqual(sum(len(x["files"]) for x in catalog["targets"]), 12)
        self.assertTrue(all(x["apk_public_key"] is None for x in catalog["targets"]))
        self.assertFalse(any(".apk" in p.name or ".rsa" in p.name for p in self.output.iterdir()))
        subprocess.run(["sha256sum", "-c", f"{PREFIX}-SHA256SUMS"],
                       cwd=self.output, check=True, stdout=subprocess.DEVNULL)

    def test_stable_requires_exact_explicit_version_and_signed_apks(self):
        for signed, version in ((None, "0.1.0"), (self.signed, "0.1.1"),
                                (self.signed, "00.1.0")):
            with self.assertRaises(ValueError):
                nightly.prepare(self.candidate, signed, self.output, COMMIT,
                                FINGERPRINT, stable_version=version)
            self.assertFalse(self.output.exists())
        nightly.prepare(self.candidate, self.signed, self.output, COMMIT,
                        FINGERPRINT, stable_version="0.1.0")
        prefix = "stable-0.1.0-" + COMMIT[:12]
        catalog = json.loads((self.output / f"{prefix}-catalog.json").read_text())
        self.assertEqual(catalog["channel"], "stable")
        self.assertEqual(catalog["alpine_packages"], "signed")
        self.assertEqual(sum(len(x["files"]) for x in catalog["targets"]), 15)

    def test_reject_corrupt_candidate(self):
        (self.candidate / "catalog.json").write_text("{}")
        with self.assertRaises(ValueError):
            self.prepare()
        self.assertFalse(self.output.exists())

    def test_reject_wrong_signing_key_even_with_valid_checksums(self):
        path = self.signed / "signing-info"
        path.write_text(path.read_text().replace(FINGERPRINT, "c" * 64))
        rehash(self.signed)
        with self.assertRaises(ValueError):
            self.prepare()
        self.assertFalse(self.output.exists())

    def test_reject_unsigned_or_missing_apk(self):
        next(self.signed.rglob("*.apk")).unlink()
        rehash(self.signed)
        with self.assertRaises(ValueError):
            self.prepare()
        self.assertFalse(self.output.exists())

    def test_reject_failed_signature_evidence(self):
        path = self.signed / "verification-info"
        path.write_text(path.read_text().replace("signature_verification=passed",
                                                "signature_verification=failed"))
        rehash(self.signed)
        with self.assertRaises(ValueError):
            self.prepare()


class VersionTests(unittest.TestCase):
    def test_increasing_native_package_version(self):
        self.assertEqual(versioning.nightly_version("0.1.0", 12, COMMIT),
                         "0.1.12+" + COMMIT[:12])
        self.assertEqual(versioning.nightly_version("0.1.0", 13, COMMIT),
                         "0.1.13+" + COMMIT[:12])

    def test_explicit_stable_version(self):
        self.assertEqual(versioning.stable_version("1.2.3", COMMIT),
                         "1.2.3+" + COMMIT[:12])
        for version in ("", "01.2.3", "1.2.3-rc", "256.0.0", "1.0.65536"):
            with self.assertRaises(ValueError):
                versioning.stable_version(version, COMMIT)

    def test_msi_limit_and_bad_inputs(self):
        for base, number, commit in (("0.1.0", 65536, COMMIT),
                                     ("0.1.0", 0, COMMIT),
                                     ("0.1.0", 1, "invalid"),
                                     ("0.1.0-rc", 1, COMMIT)):
            with self.assertRaises(ValueError):
                versioning.nightly_version(base, number, commit)


class LauncherTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.root = Path(fixture.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.assets = self.root / "assets"
        self.assets.mkdir()
        self.work = self.root / "work"
        self.work.mkdir()
        self.log = self.root / "invocations"
        self.requests = self.root / "requests"
        self.tmp = self.root / "tmp"
        self.tmp.mkdir()
        # Isolate all package managers: tests must never invoke host installers.
        import shutil
        for tool in ("sh", "grep", "sed", "awk", "wc", "tr", "mktemp", "rm",
                     "cp", "chmod", "mv", "sha256sum", "cat", "date"):
            (self.bin / tool).symlink_to(shutil.which(tool))
        self.environment = dict(os.environ, TMPDIR=str(self.tmp), PATH=str(self.bin),
                                RDC_FIXTURE_ASSETS=str(self.assets), RDC_FIXTURE_LOG=str(self.log),
                                RDC_FIXTURE_REQUESTS=str(self.requests), RDC_FIXTURE_UID="1000",
                                RDC_FIXTURE_ARCH="x86_64")
        self.executable(self.bin / "uname", '#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo "$RDC_FIXTURE_ARCH";; esac\n')
        self.executable(self.bin / "id", '#!/bin/sh\nprintf "%s\\n" "$RDC_FIXTURE_UID"\n')
        self.executable(self.bin / "curl", """#!/bin/sh
set -eu
revalidate=false
while [ "$#" -gt 0 ]; do
    case "$1" in
        -H) [ "$2" = 'Cache-Control: no-cache' ] && revalidate=true; shift 2 ;;
        -o) out=$2; shift 2 ;;
        https://github.com/KobaProduction/remote-device-commander/releases/*)
            url=$1; shift ;;
        *) shift ;;
    esac
done
printf '%s\\n' "$url" >> "$RDC_FIXTURE_REQUESTS"
case "$url" in
    */latest/download/latest.txt\\?rdc_refresh=*) name=stable-pointer ;;
    */download/nightly/latest.txt\\?rdc_refresh=*) name=nightly-pointer ;;
    */download/nightly/nightly-*) name=${url##*/} ;;
    */download/v0.1.0/stable-*) name=${url##*/} ;;
    *) exit 22 ;;
esac
case "$name" in
    *-pointer) [ "$revalidate" = true ] ;;
    *) [ "$revalidate" = false ] ;;
esac
cp "$RDC_FIXTURE_ASSETS/$name" "$out"
""")
        (self.assets / "nightly-pointer").write_text(PREFIX + "\n1\n")
        self.stable_prefix = "stable-0.1.0-" + COMMIT[:12]
        (self.assets / "stable-pointer").write_text(self.stable_prefix + "\n")

    @staticmethod
    def executable(path, text):
        path.write_text(text)
        path.chmod(0o700)

    def asset(self, target, channel="nightly", suffix=""):
        prefix = PREFIX if channel == "nightly" else self.stable_prefix
        name = f"{prefix}-rdc-client-{target}{suffix}"
        path = self.assets / name
        self.executable(path, """#!/bin/sh
set -eu
if [ "$1" = --self-check ]; then exit 0; fi
printf '%s\\n' "portable" "$*" >> "$RDC_FIXTURE_LOG"
""")
        (self.assets / f"{prefix}-SHA256SUMS").write_text(
            f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {name}\n")
        return path

    def manager(self, name):
        self.executable(self.bin / name, """#!/bin/sh
set -eu
printf '%s\\n' "$0" "$*" >> "$RDC_FIXTURE_LOG"
""")

    def launch(self, *args, arch="x86_64", root=False):
        return subprocess.run(
            ["sh", str(ROOT / "services/frontend/public/scripts/connect.sh"), *args],
            cwd=self.work, env=dict(self.environment, RDC_FIXTURE_ARCH=arch,
                                    RDC_FIXTURE_UID="0" if root else "1000"),
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10)

    def test_default_stable_portable(self):
        self.asset("x86_64-unknown-linux-musl", "stable")
        result = self.launch()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Stable", result.stdout)
        self.assertIn("--portable --temporary", self.log.read_text())
        self.assertIn("/latest/download/latest.txt", self.requests.read_text())
        self.assertNotIn("/download/nightly/", self.requests.read_text())
        self.assertFalse(list(self.tmp.iterdir()))

    def test_explicit_nightly_all_linux_targets(self):
        for arch, target in (("x86_64", "x86_64-unknown-linux-musl"),
                             ("aarch64", "aarch64-unknown-linux-musl"),
                             ("armv7l", "armv7-unknown-linux-musleabihf")):
            self.asset(target)
            result = self.launch("--nightly", arch=arch)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse(list(self.tmp.iterdir()))
        self.assertEqual(self.log.read_text().count("--portable --temporary"), 3)
        self.assertNotIn("/latest/download/", self.requests.read_text())

    def test_stable_missing_never_falls_back(self):
        (self.assets / "stable-pointer").unlink()
        self.asset("x86_64-unknown-linux-musl")
        result = self.launch()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--nightly", result.stderr)
        self.assertNotIn("/download/nightly/", self.requests.read_text())
        self.assertFalse(self.log.exists())

    def test_explicit_install_selects_native_package(self):
        self.manager("apt-get")
        self.asset("x86_64-unknown-linux-musl", "stable", ".deb")
        result = self.launch("--install", root=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(".deb", self.log.read_text())
        self.assertNotIn("--portable", self.log.read_text())
        self.assertFalse(list(self.tmp.iterdir()))
        self.log.unlink()
        self.asset("x86_64-unknown-linux-musl", "nightly", ".deb")
        result = self.launch("--nightly", "--install", root=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(PREFIX, self.log.read_text())

    def test_rpm_and_apk_and_unsupported_armv7_rpm(self):
        self.manager("rpm")
        self.asset("aarch64-unknown-linux-musl", "nightly", ".rpm")
        result = self.launch("--install", "--nightly", root=True, arch="aarch64")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(".rpm", self.log.read_text())
        self.log.unlink()
        self.assertNotEqual(self.launch("--install", "--nightly", root=True, arch="armv7l").returncode, 0)
        self.assertFalse(self.log.exists())
        (self.bin / "rpm").unlink()
        self.manager("apk")
        self.asset("armv7-unknown-linux-musleabihf", "stable", ".apk")
        result = self.launch("--install", root=True, arch="armv7l")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("verify ", self.log.read_text())
        self.assertIn("add ", self.log.read_text())
        self.assertNotIn("--allow-untrusted", self.log.read_text())

    def test_bad_checksum_does_not_run_or_install(self):
        path = self.asset("x86_64-unknown-linux-musl")
        path.write_bytes(b"corrupted")
        self.assertNotEqual(self.launch("--nightly").returncode, 0)
        self.manager("apt-get")
        path = self.asset("x86_64-unknown-linux-musl", "stable", ".deb")
        path.write_bytes(b"corrupted")
        self.assertNotEqual(self.launch("--install", root=True).returncode, 0)
        self.assertFalse(self.log.exists())
        self.assertFalse(list(self.tmp.iterdir()))

    def test_install_requires_root_and_rejects_conflicts(self):
        self.manager("apt-get")
        for args in (("--install",), ("--nightly", "--stable"),
                     ("--portable", "--install"), ("--unknown",)):
            self.assertNotEqual(self.launch(*args).returncode, 0)
        self.assertFalse(self.requests.exists())
        self.assertFalse(self.log.exists())

    def test_reject_invalid_pointer_and_unsupported_architecture(self):
        (self.assets / "stable-pointer").write_text(PREFIX + "\n")
        self.assertNotEqual(self.launch().returncode, 0)
        self.assertNotEqual(self.launch("--nightly", arch="mips").returncode, 0)
        self.assertFalse(self.log.exists())

    def test_reports_progress_and_stage_errors(self):
        target = "x86_64-unknown-linux-musl"
        path = self.asset(target)
        result = self.launch("--nightly")
        self.assertEqual(result.returncode, 0, result.stderr)
        stages = ("Starting launcher", "Resolving Nightly release",
                  "Downloading SHA256SUMS", "Downloading client",
                  "Verifying SHA-256", "Running native self-check",
                  "Starting portable client", "Client exited",
                  "Removing temporary files")
        positions = [result.stderr.index(stage) for stage in stages]
        self.assertEqual(positions, sorted(positions))
        path.write_bytes(b"damaged")
        result = self.launch("--nightly")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256 verification failed", result.stderr)
        self.assertNotIn("Starting portable client", result.stderr)
        self.assertIn("Removing temporary files", result.stderr)

    def test_missing_manifest_reports_download_failure(self):
        result = self.launch("--nightly")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Downloading SHA256SUMS", result.stderr)
        self.assertIn("SHA256SUMS download failed", result.stderr)
        self.assertNotIn("Starting portable client", result.stderr)

    def test_existing_directory_is_untouched(self):
        self.asset("x86_64-unknown-linux-musl")
        (self.work / "rdc-portable").symlink_to(self.assets, target_is_directory=True)
        self.assertEqual(self.launch("--nightly").returncode, 0)
        self.assertTrue((self.work / "rdc-portable").is_symlink())
        self.assertFalse(list(self.tmp.iterdir()))


class PublicationTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.root = Path(fixture.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.remote = self.root / "remote"
        self.remote.mkdir()
        self.assets = self.remote / "assets"
        self.assets.mkdir()
        self.release = self.remote / "release.json"
        self.tag = self.remote / "tag"
        self.environment = dict(os.environ, PATH=str(self.bin) + ":" + os.environ["PATH"],
                                RDC_FIXTURE_REMOTE=str(self.remote),
                                GITHUB_REF="refs/heads/main", GITHUB_EVENT_NAME="push",
                                GITHUB_REPOSITORY="KobaProduction/remote-device-commander")
        gh = self.bin / "gh"
        gh.write_text("""#!/usr/bin/env python3
import json
import os
from pathlib import Path
import shutil
import sys

root = Path(os.environ["RDC_FIXTURE_REMOTE"])
assets = root / "assets"
release = root / "release.json"
tag = root / "tag"
args = sys.argv[1:]
def fail(message):
    print(message, file=sys.stderr)
    sys.exit(1)
if args[:1] == ["api"]:
    if "-i" in args:
        if args[-1].endswith("/git/ref/tags/nightly") and tag.exists():
            print("HTTP/2.0 200 OK")
            sys.exit(0)
        print("HTTP/2.0 404 Not Found")
        sys.exit(1)
    if "PATCH" in args:
        assert args[3].endswith("/git/refs/tags/nightly")
        if not tag.exists():
            fail("gh: Not Found (HTTP 404)")
    elif "POST" in args:
        assert "ref=refs/tags/nightly" in args
    else:
        fail("unexpected API operation")
    tag.write_text(next(x[4:] for x in args if x.startswith("sha=")))
    sys.exit(0)
assert args[0] == "release" and args[2] == "nightly"
action = args[1]
if action == "view":
    if not release.exists():
        fail("release not found")
    state = json.loads(release.read_text())
    state["assets"] = [{"name": p.name, "size": p.stat().st_size} for p in assets.iterdir()]
    print(json.dumps(state))
elif action == "create":
    assert "--draft" in args and "--prerelease" in args and "--latest=false" in args
    release.write_text(json.dumps({"tagName": "nightly", "isDraft": True, "isPrerelease": True}))
elif action == "download":
    name = args[args.index("--pattern") + 1]
    destination = Path(args[args.index("--dir") + 1])
    shutil.copyfile(assets / name, destination / name)
elif action == "upload":
    source = Path(args[3])
    destination = assets / source.name
    failure = os.environ.get("RDC_FIXTURE_UPLOAD_FAILURE")
    if failure and failure in source.name:
        fail("synthetic upload failure")
    if destination.exists() and "--clobber" not in args:
        fail("duplicate asset")
    shutil.copyfile(source, destination)
elif action == "edit":
    assert "--draft=false" in args and "--prerelease" in args and "--latest=false" in args
    state = json.loads(release.read_text())
    state["isDraft"] = False
    release.write_text(json.dumps(state))
elif action == "delete-asset":
    (assets / args[3]).unlink()
else:
    fail("unexpected release operation")
""")
        gh.chmod(0o700)

    def publish(self, number, commit, fail_upload=False, event="push"):
        version = f"0.1.{number}+{commit[:12]}"
        prefix = "nightly-" + version.replace("+", "-")
        source = self.root / prefix
        if not source.exists():
            source.mkdir()
            (source / f"{prefix}-catalog.json").write_text(json.dumps({
                "channel": "nightly", "version": version, "commit": commit}))
            (source / f"{prefix}-rdc-client").write_bytes(commit.encode())
            paths = sorted(source.iterdir())
            (source / f"{prefix}-SHA256SUMS").write_text("".join(
                f"{nightly.digest(path)}  {path.name}\n" for path in paths))
        environment = dict(self.environment, GITHUB_SHA=commit, GITHUB_EVENT_NAME=event)
        if fail_upload:
            environment["RDC_FIXTURE_UPLOAD_FAILURE"] = "-rdc-client"
        result = subprocess.run(
            ["bash", str(ROOT / "scripts/publish-client-nightly.sh"), str(source), str(number)],
            cwd=self.root, env=environment, capture_output=True, text=True, timeout=30)
        return result, prefix

    def test_create_update_retention_and_stale_build(self):
        first, one = self.publish(1, "a" * 40)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual((self.assets / "latest.txt").read_text(), one + "\n1\n")
        self.assertFalse(json.loads(self.release.read_text())["isDraft"])
        second, two = self.publish(2, "b" * 40)
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertTrue((self.assets / f"{one}-rdc-client").exists())
        third, three = self.publish(3, "c" * 40)
        self.assertEqual(third.returncode, 0, third.stderr)
        self.assertFalse((self.assets / f"{one}-rdc-client").exists())
        self.assertTrue((self.assets / f"{two}-rdc-client").exists())
        retry, _ = self.publish(3, "c" * 40)
        self.assertEqual(retry.returncode, 0, retry.stderr)
        stale, _ = self.publish(2, "b" * 40)
        self.assertEqual(stale.returncode, 0, stale.stderr)
        self.assertEqual((self.assets / "latest.txt").read_text(), three + "\n3\n")
        self.assertEqual(self.tag.read_text(), "c" * 40)

    def test_failed_upload_preserves_successful_pointer(self):
        result, first = self.publish(1, "a" * 40)
        self.assertEqual(result.returncode, 0, result.stderr)
        result, _ = self.publish(2, "b" * 40, fail_upload=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.assets / "latest.txt").read_text(), first + "\n1\n")
        self.assertEqual(self.tag.read_text(), "a" * 40)

    def test_manual_candidate_cannot_publish(self):
        result, _ = self.publish(1, "a" * 40, event="workflow_dispatch")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.release.exists())


class StablePublicationTests(unittest.TestCase):
    def setUp(self):
        self.fixture = NightlyTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.root = self.fixture.root
        self.output = self.fixture.output
        nightly.prepare(self.fixture.candidate, self.fixture.signed, self.output,
                        COMMIT, FINGERPRINT, stable_version="0.1.0")
        self.remote = self.root / "stable-remote"
        self.remote.mkdir()
        self.bin = self.root / "stable-bin"
        self.bin.mkdir()
        self.release = self.remote / "release.json"
        self.tag = self.remote / "tag"
        gh = self.bin / "gh"
        gh.write_text("""#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys
root = Path(os.environ["RDC_FIXTURE_REMOTE"])
release = root / "release.json"
tag = root / "tag"
args = sys.argv[1:]
if args[0] == "api":
    endpoint = next(x for x in args if x.startswith("repos/"))
    assert endpoint.endswith("/v0.1.0")
    if "-i" in args:
        print("HTTP/2 200 OK" if tag.exists() else "HTTP/2 404 Not Found")
        sys.exit(0 if tag.exists() else 1)
    assert tag.exists()
    print(tag.read_text())
    sys.exit(0)
assert args[0] == "release" and args[2] == "v0.1.0"
if args[1] == "view":
    if not release.exists():
        sys.exit(1)
    print(release.read_text())
elif args[1] == "create":
    assert not release.exists() and not tag.exists()
    assert "--draft" in args and "--prerelease" not in args and "--latest=false" in args
    files = [Path(x) for x in args[3:args.index("--target")]]
    pointers = [p for p in files if p.name == "latest.txt"]
    assert len(pointers) == 1
    assert pointers[0].read_text() == "stable-0.1.0-aaaaaaaaaaaa\\n"
    release.write_text(json.dumps({
        "isDraft": True, "isPrerelease": False, "tagName": args[2],
        "targetCommitish": args[args.index("--target") + 1],
        "assets": [{"name": p.name, "size": p.stat().st_size} for p in files]
    }))
elif args[1] == "edit":
    assert "--draft=false" in args and "--latest=true" in args
    data = json.loads(release.read_text())
    data["isDraft"] = False
    release.write_text(json.dumps(data))
    tag.write_text(data["targetCommitish"])
else:
    raise AssertionError(args)
""")
        gh.chmod(0o700)

    def publish(self, event="workflow_dispatch"):
        return subprocess.run(
            ["bash", str(ROOT / "scripts/publish-client-stable.sh"),
             str(self.output), "0.1.0"],
            env=dict(os.environ, PATH=str(self.bin) + ":" + os.environ["PATH"],
                     RDC_FIXTURE_REMOTE=str(self.remote), GITHUB_SHA=COMMIT,
                     GITHUB_EVENT_NAME=event, GITHUB_REF="refs/heads/main",
                     GITHUB_REPOSITORY="KobaProduction/remote-device-commander"),
            capture_output=True, text=True, timeout=30)

    def test_explicit_publish_and_refuse_overwrite(self):
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        state = self.release.read_text()
        self.assertFalse(json.loads(state)["isDraft"])
        self.assertEqual(self.tag.read_text(), COMMIT)
        self.assertNotEqual(self.publish().returncode, 0)
        self.assertEqual(self.release.read_text(), state)

    def test_push_cannot_publish_stable(self):
        self.assertNotEqual(self.publish("push").returncode, 0)
        self.assertFalse(self.release.exists())

    def test_existing_tag_blocks_stable(self):
        self.tag.write_text("b" * 40)
        self.assertNotEqual(self.publish().returncode, 0)
        self.assertFalse(self.release.exists())
        self.assertEqual(self.tag.read_text(), "b" * 40)


if __name__ == "__main__":
    unittest.main()
