"""Integration check against the built CLI. Uses disposable keys and two loopback origins."""
import base64
import http.server
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

from registry import Ed25519PrivateKey, canonical, digest, encode, pack, sign


class Source:
    def __init__(self, stack, root, name):
        self.path = root / name
        self.key = Ed25519PrivateKey.generate()
        self.requests = []
        self.stall = False
        source = self

        class Handler(http.server.SimpleHTTPRequestHandler):
            def __init__(self, *args):
                super().__init__(*args, directory=source.path)

            def do_GET(self):
                source.requests.append(self.path)
                if source.stall:
                    threading.Event().wait(20)
                    return
                super().do_GET()

        server = stack.enter_context(http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        stack.callback(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_port}"
        self.setting = dict(id=name, name=name, type="static", url=self.url + "/index.json",
                            publicKey=self.key.public_key().public_bytes_raw().hex())

    def publish(self, packages, revision):
        # The production generator accepts HTTPS only. Re-sign the loopback test URLs.
        with patch.dict(os.environ, REGISTRY_SIGNING_KEY=self.key.private_bytes_raw().hex()):
            sign(self.path, self.setting["id"], "https://example.org", revision, packages)
        index = self.path / "index.json"
        envelope = json.loads(index.read_bytes())
        payload = base64.b64decode(envelope["payload"]).replace(b"https://example.org", self.url.encode())
        envelope.update(payload=encode(payload), signature=encode(self.key.sign(payload)))
        index.write_bytes(canonical(envelope))


def journey(root, binary, first, second):
    packaged = "--packaged" in sys.argv
    user = root / "User"
    user.mkdir(parents=True)
    extensions = root / "extensions"

    def configure(*sources, tips=False):
        stores = [dict(id="open-vsx", enabled=tips), dict(id="zed-community", enabled=False), *sources]
        path = user / "settings.json"
        settings = json.loads(path.read_bytes()) if path.exists() else {}
        settings.update({"extensions.stores": stores, "extensions.verifySignature": False})
        path.write_text(json.dumps(settings))

    def run(*args, reject=False):
        command = [binary]
        env = dict(os.environ, VSCODE_DEV="1", HOME=str(root))
        if packaged:
            for name in ("VSCODE_DEV", "VSCODE_GPUI_EXTENSIONS", "VSCODE_SRC"):
                env.pop(name, None)
        if not any(arg.startswith("--extensionDevelopmentPath=") for arg in args):
            env["ELECTRON_RUN_AS_NODE"] = "1"
            command.append("app/out/cli.js")
        command.extend(["--user-data-dir", root, "--extensions-dir", extensions, *args])
        result = subprocess.run(command, text=True, timeout=90, stderr=subprocess.STDOUT, stdout=subprocess.PIPE, env=env)
        if result.returncode < 0 or bool(result.returncode) != reject:
            raise RuntimeError(f"{args} returned {result.returncode}: {result.stdout}")
        return result.stdout

    def check(version):
        output = run("--list-extensions", "--show-versions")
        if "rscode.theme@" + version not in output.splitlines():
            raise RuntimeError(output)
        profile = json.loads((extensions / "extensions.json").read_bytes())
        row = next(item for item in profile if item["identifier"]["id"] == "rscode.theme")
        if row["metadata"]["store"] != first.setting["id"]:
            raise RuntimeError("installation changed source")

    languages = ("javascript", "typescript", "rust")

    def invoke(phase, node=False):
        checks = Path("port/fixtures/extensions/registry-tests").resolve()
        options = ["--node"] if node else []
        if phase == "disabled":
            options.extend("--disable-extension=example.example-" + language for language in languages)
        with patch.dict(os.environ, REGISTRY_PHASE=phase, REGISTRY_RUNTIME="node" if node else "bun"):
            log = run(*options, "--disable-workspace-trust", "--extensionDevelopmentPath=" + str(checks),
                      "--extensionTestsPath=" + str(checks / "tests"))
            if "ok registry " + phase not in log:
                raise RuntimeError(log)

    if packaged:
        configure()
        invoke("offline")
        if first.requests or second.requests:
            raise RuntimeError("offline launch contacted a registry")
        configure(first.setting)
        invoke("builtin")
        if "--recommendations" in sys.argv:
            def offers():
                database = user / "globalStorage/state.vscdb"
                with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
                    return db.execute("SELECT key FROM ItemTable WHERE key LIKE 'extensionsAssistant/productRecommendations/%'").fetchall()

            # --extensionTestsPath uses in-memory storage. Run a development
            # extension in a regular window to observe the real profile on disk.
            def tip_window(phase):
                checks = Path("port/fixtures/extensions/registry-tests").resolve()
                marker = root / phase
                with patch.dict(os.environ, REGISTRY_PHASE=phase, REGISTRY_MARKER=str(marker)):
                    log = run("--disable-workspace-trust", "--extensionDevelopmentPath=" + str(checks))
                if not marker.exists() or marker.read_text() != phase:
                    raise RuntimeError(log)

            tip_window("no-tip")
            if offers():
                raise RuntimeError("disabled product source issued a recommendation")
            configure(first.setting, tips=True)
            for phase in ("dismiss", "dismissed"):
                tip_window(phase)
                if offers() != [("extensionsAssistant/productRecommendations/open-vsx/example.example-javascript",)]:
                    raise RuntimeError(f"unexpected recommendation history: {offers()}")
        if "rscode.theme" in run("--list-extensions"):
            raise RuntimeError("unexpected duplicate user installation")
        return

    if "--commands" in sys.argv:
        # Check the offline profile before installing anything into it.
        builtins = root / "builtins"
        builtins.mkdir()
        for folder in Path("upstream/extensions").iterdir():
            if folder.is_dir():
                (builtins / folder.name).symlink_to(folder.resolve(), target_is_directory=True)
        shutil.copytree("extensions/rscode-theme", builtins / "rscode-theme")
        with patch.dict(os.environ, VSCODE_GPUI_EXTENSIONS=str(builtins)):
            configure()
            invoke("offline")
            configure(first.setting)
            invoke("builtin")
        if "rscode.theme" in run("--list-extensions"):
            raise RuntimeError("unexpected duplicate user installation")
    configure(first.setting, second.setting)
    run("--install-extension", "rscode.theme")
    check("1.0.0")
    if "--commands" in sys.argv:
        for language in languages:
            run("--install-extension", "example.example-" + language)
        invoke("installed")
        invoke("restart", node=True)
    configure(second.setting, first.setting)
    run("--update-extensions")
    check("1.0.0")
    if "--failures" in sys.argv:
        failures(root, first, second, run, check, configure)
    first.publish(list(root.parent.glob("*v2.vsix")), 10)
    configure(second.setting, dict(first.setting, enabled=False))
    run("--update-extensions")
    check("1.0.0")
    configure(second.setting, first.setting)
    run("--update-extensions")
    check("2.0.0")
    if "--commands" in sys.argv:
        invoke("updated")
        invoke("disabled", node=True)
        for language in languages:
            run("--uninstall-extension", "example.example-" + language)
        invoke("removed")
    run("--install-extension", "rscode.theme@1.0.0", "--force")
    check("1.0.0")
    run("--uninstall-extension", "rscode.theme")
    if "rscode.theme" in run("--list-extensions"):
        raise RuntimeError("uninstall failed")


def failures(root, first, second, run, check, configure):
    """Every rejected attempt must preserve the original source and working v1."""
    index = first.path / "index.json"
    original = index.read_bytes()
    first.publish([root.parent / "v2.vsix"], 2)
    envelope = json.loads(index.read_bytes())
    payload = json.loads(base64.b64decode(envelope["payload"]))
    package = first.path / "packages/rscode.theme/2.0.0/universal.vsix"
    good = package.read_bytes()

    def write(revision, data=good, **changes):
        snapshot = json.loads(base64.b64decode(envelope["payload"]))
        snapshot["revision"] = revision
        release = next(e for e in snapshot["extensions"] if e["id"] == "rscode.theme")["versions"][-1]
        release.update(sha256=digest(data), signature=encode(first.key.sign(data)), **changes)
        package.write_bytes(data)
        raw = canonical(snapshot)
        index.write_bytes(canonical(dict(envelope, payload=encode(raw), signature=encode(first.key.sign(raw)))))

    def reject(case, expected):
        first.requests.clear()
        second.requests.clear()
        log = run("--install-extension", "rscode.theme@2.0.0", "--force", reject=True)
        if expected not in log:
            raise RuntimeError(f"{case} failed for an unexpected reason: {log}")
        if second.requests:
            raise RuntimeError(f"{case} fell back to the other store: {second.requests}")
        if case != "wrong key" and not first.requests:
            raise RuntimeError(f"{case} did not reach the registry: {log}")
        if case == "replay" and any(path.endswith(".vsix") for path in first.requests):
            raise RuntimeError("replayed release reached the downloader")
        check("1.0.0")
        print("rejected", case, flush=True)

    configure(second.setting, dict(first.setting, publicKey=second.setting["publicKey"]))
    reject("wrong key", "cannot be installed because its store")
    configure(second.setting, first.setting)
    index.write_bytes(canonical(dict(envelope, payload=encode(b"{}"))))
    reject("tampered index", "signature error")
    raw = canonical(dict(payload, expiresAt="2000-01-01T00:00:00Z"))
    index.write_bytes(canonical(dict(envelope, payload=encode(raw), signature=encode(first.key.sign(raw)))))
    reject("expired index", "Expired registry")
    write(3)
    package.write_bytes(good + b"corrupt")
    reject("corrupt package", "Package digest mismatch")
    write(2)
    reject("replay", "Registry rollback")
    write(4, (root.parent / "v1.vsix").read_bytes())
    reject("manifest mismatch", "Package identity mismatch")
    write(5, targetPlatform="web")
    reject("incompatible platform", "No compatible release")
    theme = root.parent / "theme"
    manifest = theme / "package.json"
    before = manifest.read_bytes()
    manifest.write_bytes(canonical(dict(json.loads(before), extensionDependencies=["missing.dep"])))
    write(6, pack(theme), dependencies=["missing.dep"])
    manifest.write_bytes(before)
    reject("missing dependency", "Missing dependency 'missing.dep'")
    write(7)
    first.stall = True
    reject("timeout", "timeout: global")
    first.stall = False
    first.requests.clear()
    second.requests.clear()
    run("--install-extension", "rscode.theme@2.0.0", "--force")
    check("2.0.0")
    if second.requests or not any(path.endswith(".vsix") for path in first.requests):
        raise RuntimeError("retry did not download exclusively from the failed store")
    run("--install-extension", "rscode.theme@1.0.0", "--force")
    check("1.0.0")
    index.write_bytes(original)
    package.write_bytes(good)


if __name__ == "__main__":
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        theme = root / "theme"
        shutil.copytree(Path("extensions/rscode-theme"), theme)
        v1, v2 = root / "v1.vsix", root / "v2.vsix"
        v1.write_bytes(pack(theme))
        manifest = theme / "package.json"
        manifest.write_text(manifest.read_text().replace("1.0.0", "2.0.0"))
        v2.write_bytes(pack(theme))
        examples = []
        if "--commands" in sys.argv:
            for language in ("javascript", "typescript", "rust"):
                source = Path("extensions/examples") / language
                stage = root / language
                stage.mkdir()
                for name in ("package.json", "LICENSE", "README.md", "extension.wasm" if language == "rust" else "extension.js"):
                    shutil.copy(source / name, stage)
                vsix = root / (language + ".vsix")
                vsix.write_bytes(pack(stage))
                examples.append(vsix)
                manifest = stage / "package.json"
                metadata = json.loads(manifest.read_bytes())
                metadata["version"] = "2.0.0"
                manifest.write_text(json.dumps(metadata))
                (root / (language + "-v2.vsix")).write_bytes(pack(stage))
        for a, b in [("alpha", "beta"), ("beta", "alpha")]:
            pair = root / (a + b)
            first, second = Source(stack, pair, a), Source(stack, pair, b)
            first.publish([v1, *examples], 1)
            second.publish([v2], 1)
            journey(root / ("profile-" + a), sys.argv[1], first, second)
            print("ok", a)
