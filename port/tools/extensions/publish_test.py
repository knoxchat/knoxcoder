"""Deployment dry run with disposable data and the site's actual nginx routes."""

import base64
from contextlib import chdir
import os
from unittest.mock import patch
import hashlib
import json
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import tempfile
import time
import unittest
import urllib.request

from publish import BASE, Releases, build, deploy, identity, publish, sign, verify_public


class Moderation(unittest.TestCase):
    def test_build_uses_base_owners_for_new_submissions_and_updates(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            tools = root / "port/tools/extensions"
            tools.mkdir(parents=True)
            for name in ("registry.py", "registry.py.lock"):
                shutil.copy(Path("port/tools/extensions") / name, tools)
            template = Path("extensions/rscode-theme").resolve()
            with chdir(root):
                def git(*args):
                    return subprocess.check_output(["git", *args], text=True).strip()

                def commit():
                    git("add", "registry", "extensions")
                    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                        "commit", "--no-gpg-sign", "-qm", "test submission")
                    return git("rev-parse", "HEAD")

                git("init", "-q")
                Path("extensions").mkdir()
                Path("registry").mkdir()
                owners = Path("registry/owners.json")
                owners.write_text(json.dumps({"community": ["author"], "rscode": ["maintainer"]}))
                base = commit()
                folder = Path("extensions/community-theme")
                shutil.copytree(template, folder)
                shutil.copytree(template, "extensions/builtin/theme")
                manifest = folder / "package.json"
                data = json.loads(manifest.read_bytes())
                data["publisher"] = "community"
                for version in ("1.0.0", "1.1.0"):
                    data["version"] = version
                    manifest.write_text(json.dumps(data))
                    head = commit()
                    output = root / version
                    build(output, base, "author", "")
                    self.assertTrue((output / "community.theme.vsix").is_file())
                    with self.assertRaisesRegex(ValueError, "unapproved publisher"):
                        build(root / ("wrong-" + version), base, "other", "")
                    base = head

                owners.write_text(json.dumps({"rscode": ["author"], "community": ["author"]}))
                data["publisher"] = "rscode"
                manifest.write_text(json.dumps(data))
                commit()
                with self.assertRaisesRegex(ValueError, "unapproved publisher"):
                    build(root / "claim", base, "author", "")

    def test_submit_and_update(self):
        owners = {"community": ["author"], "rscode": ["maintainer"]}
        for version in ("1.0.0", "1.1.0"):
            manifest = dict(name="theme", publisher="community", version=version)
            self.assertEqual(identity(manifest, owners, "author"), "community.theme")
            with self.assertRaises(ValueError):
                identity(manifest, owners, "other")
            with self.assertRaises(ValueError):
                identity(dict(manifest, publisher="rscode"), owners, "author")


class Deployment(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.live = self.root / "registry"
        self.live.mkdir()
        self.releases = []

    def stage(self, version, data):
        stage = Path(tempfile.mkdtemp(dir=self.live))
        path = f"packages/rscode.theme/{version}/universal.vsix"
        package = stage / path
        package.parent.mkdir(parents=True)
        package.write_bytes(data)
        self.releases.append(dict(url=f"{BASE}/{path}", sha256=hashlib.sha256(data).hexdigest()))
        payload = json.dumps(dict(extensions=[dict(versions=self.releases)])).encode()
        envelope = dict(payload=base64.b64encode(payload).decode())
        (stage / "index.json").write_text(json.dumps(envelope))
        return stage

    def verify(self, url, sha):
        data = (self.live / url.removeprefix(BASE + "/")).read_bytes()
        self.assertEqual(hashlib.sha256(data).hexdigest(), sha)

    def test_signed_dry_run(self):
        output = self.root / "artifacts"
        build(output, "", "", "rscode-theme")
        key = secrets.token_hex(32)
        files = [output / "rscode.theme.vsix"]
        index = self.live / "index.json"
        for revision in (1, 1, 2, 3):
            stage = Path(tempfile.mkdtemp(dir=self.live))
            previous = index.read_bytes() if index.exists() else None
            if previous:
                (stage / "index.json").write_bytes(previous)
            withdrawal = ["rscode.theme", version, "test removal"] if revision == 3 else []
            sign(stage, revision, files if revision == 1 else [], withdrawal, key)
            deploy(stage, self.live, self.verify)
            payload = json.loads(base64.b64decode(json.loads(index.read_bytes())["payload"]))
            self.assertEqual(payload["revision"], revision)
            if revision == 1:
                version = payload["extensions"][0]["versions"][0]["version"]
                if previous:
                    self.assertEqual(index.read_bytes(), previous)
            if revision == 3:
                self.assertEqual(payload["extensions"], [])
                self.assertEqual(payload["withdrawals"][0]["reason"], "test removal")

    def test_release_archive_restores_a_lost_site_and_rejects_bad_assets(self):
        output = self.root / "artifacts"
        build(output, "", "", "rscode-theme")
        key = secrets.token_hex(32)
        pin = subprocess.check_output([
            "uv", "run", "--with", "cryptography==46.0.5", "python", "-c",
            "import os; from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as Key; "
            "print(Key.from_private_bytes(bytes.fromhex(os.environ['TEST_KEY'])).public_key().public_bytes_raw().hex())"
        ], env=dict(os.environ, TEST_KEY=key), text=True).strip()
        assets = {}

        def gh(*args):
            if args[0] == "api":
                return json.dumps([[dict(tag_name=tag, draft=False, assets=[dict(name=n) for n in files])
                                    for tag, files in assets.items()]])
            tag = args[2]
            if args[1] == "create":
                self.assertIn("--latest=false", args)
                self.assertIn("--prerelease", args)
                self.assertNotIn(tag, assets)
                assets[tag] = {Path(p).name: Path(p).read_bytes() for p in args[args.index("--notes") + 2:]}
            else:
                self.assertEqual(args[1], "download")
                Path(args[args.index("--output") + 1]).write_bytes(assets[tag][args[args.index("--pattern") + 1]])

        with patch.object(Releases, "gh", side_effect=gh), patch.dict(os.environ, GITHUB_REPOSITORY="fixture/project"):
            def run(revision, *, bootstrap=False, recover="", verify=None, expected=None):
                env = dict(GH_TOKEN="fixture", REGISTRY_PUBLIC_KEY=pin, GITHUB_RUN_NUMBER=str(revision),
                           GITHUB_SHA="a" * 40, BOOTSTRAP=str(bootstrap).lower(), RESTORE_REVISION=recover,
                           EXTENSION="rscode-theme" if bootstrap else "", WITHDRAW="", VERSION="", REASON="",
                           EXPECTED_DIGEST=expected or hashlib.sha256((output / "rscode.theme.vsix").read_bytes()).hexdigest())
                with patch.dict(os.environ, env):
                    if not recover:
                        os.environ["REGISTRY_SIGNING_KEY"] = key
                    else:
                        os.environ.pop("REGISTRY_SIGNING_KEY", None)
                    publish(output if bootstrap else self.root / "no-artifact", self.live, verify or self.verify)

            with self.assertRaisesRegex(ValueError, "approved build"):
                run(1, bootstrap=True, expected="0" * 64)
            self.assertFalse(assets)
            run(1, bootstrap=True)
            index = self.live / "index.json"
            original = index.read_bytes()

            def interrupt(url, sha):
                raise InterruptedError

            with self.assertRaises(InterruptedError):
                run(2, verify=interrupt)
            self.assertEqual(index.read_bytes(), original)
            self.assertEqual(list(assets["registry-2"]), ["index.json"])
            run(2)
            self.assertEqual(index.read_bytes(), assets["registry-2"]["index.json"])
            shutil.rmtree(self.live)
            self.live.mkdir()
            with self.assertRaisesRegex(ValueError, "rollback"):
                run(3, recover="3")
            run(4, recover="2")
            self.assertEqual(index.read_bytes(), assets["registry-2"]["index.json"])
            self.assertEqual(len(assets), 2)
            shutil.rmtree(self.live / "packages")
            package = next(n for n in assets["registry-1"] if n.endswith(".vsix"))
            assets["registry-1"][package] = b"corrupt"
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                run(5, recover="2")
            self.assertEqual(index.read_bytes(), assets["registry-2"]["index.json"])

    def test_interruption_retry_collision(self):
        deploy(self.stage("1.0.0", b"first"), self.live, self.verify)
        index = self.live / "index.json"
        previous = index.read_bytes()
        stage = self.stage("2.0.0", b"second")

        def interrupt(url, sha):
            self.verify(url, sha)
            if "2.0.0" in url:
                raise InterruptedError

        with self.assertRaises(InterruptedError):
            deploy(stage, self.live, interrupt)
        self.assertEqual(index.read_bytes(), previous)
        self.verify(self.releases[0]["url"], self.releases[0]["sha256"])
        deploy(stage, self.live, self.verify)
        current = index.read_bytes()
        self.assertNotEqual(current, previous)
        with self.assertRaisesRegex(ValueError, "immutable"):
            deploy(self.stage("1.0.0", b"changed"), self.live, self.verify)
        self.assertEqual(index.read_bytes(), current)
        for release in self.releases[:2]:
            self.verify(release["url"], release["sha256"])

    @unittest.skipUnless(shutil.which("nginx"), "requires nginx")
    def test_site_redeploy(self):
        conf = Path("site/nginx.conf").read_text()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        origin = f"http://127.0.0.1:{port}/registry"
        conf = conf.replace("listen 80;", f"listen 127.0.0.1:{port};").replace("listen [::]:80;", "")
        conf = conf.replace("root /srv;", f"root {self.root};")
        for version in ("1.0.0", "2.0.0"):
            site = self.root / version
            site.mkdir()
            config = conf.replace("/usr/share/nginx/html", str(site))
            (self.root / "nginx.conf").write_text(
                "daemon off; pid nginx.pid; error_log stderr; events {} http { access_log off; "
                "client_body_temp_path body; proxy_temp_path proxy; fastcgi_temp_path fastcgi; "
                "uwsgi_temp_path uwsgi; scgi_temp_path scgi; "
                + config + " }"
            )
            server = subprocess.Popen(["nginx", "-p", str(self.root), "-c", "nginx.conf", "-e", "stderr"])
            try:
                for _ in range(100):
                    try:
                        socket.create_connection(("127.0.0.1", port), timeout=1).close()
                        break
                    except OSError:
                        time.sleep(0.02)

                def check(url, sha):
                    verify_public(url.replace(BASE, origin), sha)

                if self.releases:
                    check(self.releases[0]["url"], self.releases[0]["sha256"])
                deploy(self.stage(version, version.encode()), self.live, check)
                with urllib.request.urlopen(origin + "/index.json", timeout=3) as response:
                    self.assertEqual(response.read(), (self.live / "index.json").read_bytes())
                    self.assertEqual(response.headers["Cache-Control"], "no-cache")
            finally:
                server.terminate()
                server.wait(timeout=5)


if __name__ == "__main__":
    unittest.main(verbosity=2)
