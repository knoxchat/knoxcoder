"""Build reviewed inputs separately from the protected registry writer."""

import base64
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tempfile
import urllib.request

BASE = "https://rscode.app/registry"
GENERATOR = ["uv", "run", "--locked", "--script", "port/tools/extensions/registry.py"]


def git(*args):
    return subprocess.check_output(["git", *args])


def identity(manifest, owners, author):
    publisher = manifest["publisher"]
    name = manifest["name"]
    if not all(re.fullmatch("[a-z0-9][a-z0-9-]*", s) for s in (publisher, name)):
        raise ValueError("invalid publisher or name")
    if publisher not in owners or (author is not None and author not in owners[publisher]):
        raise ValueError(f"unapproved publisher {publisher}")
    return f"{publisher}.{name}"


def build(output, base, author, selected):
    if base:
        if not author:
            raise ValueError("missing PR author")
        # Never authorize a submission with a map edited by the submission itself.
        if git("ls-tree", base, "--", "registry/owners.json"):
            owners = json.loads(git("show", f"{base}:registry/owners.json"))
        else:
            # Bootstrap the first registry PR with only the repository owner.
            owners = {"rscode": ["rokartur"]}
        changes = git("diff", "--name-only", "-z", base, "HEAD", "--", "extensions/")
        names = sorted({Path(os.fsdecode(p)).parts[1] for p in changes.split(b"\0") if p})
    else:
        author = None
        owners = json.loads(Path("registry/owners.json").read_bytes())
        names = [selected] if selected else []
    output.mkdir()
    for name in names:
        if base and name in ("builtin", "examples"):
            continue  # Shipped built-ins and SDK samples are not submissions.
        if not re.fullmatch("[a-z0-9][a-z0-9-]*", name):
            raise ValueError("invalid extension directory")
        folder = Path("extensions") / name
        manifest = folder / "package.json"
        if folder.is_symlink() or manifest.is_symlink():
            raise ValueError("unexpected symlink")
        package = identity(json.loads(manifest.read_bytes()), owners, author)
        if base and git("ls-tree", base, "--", str(manifest)):
            old = json.loads(git("show", f"{base}:{manifest}"))
            if identity(old, owners, author) != package:
                raise ValueError("cannot transfer identity in an update")
        vsix = output / f"{package}.vsix"
        if vsix.exists():
            raise ValueError("duplicate submission")
        subprocess.run([*GENERATOR, "pack", folder, vsix], check=True)
        print(package, digest(vsix), flush=True)


def sign(stage, revision, files, withdrawal, key):
    args = [*GENERATOR, "sign", stage, "rscode", BASE, str(revision), *files]
    if any(withdrawal):
        if files or not all(s.strip() for s in withdrawal):
            raise ValueError("withdrawal requires ID, version and reason only")
        args.extend(["--withdraw", *withdrawal])
    subprocess.run(args, env=dict(os.environ, REGISTRY_SIGNING_KEY=key), check=True)


def stream_digest(stream):
    result = hashlib.sha256()
    while chunk := stream.read(1024 * 1024):
        result.update(chunk)
    return result.hexdigest()


def digest(path):
    with path.open("rb") as stream:
        return stream_digest(stream)


def verify_public(url, digest):
    with urllib.request.urlopen(url, timeout=30) as response:
        if response.geturl() != url or stream_digest(response) != digest:
            raise ValueError(f"public package mismatch at {url}")


def deploy(stage, live, verify=verify_public):
    index = stage / "index.json"
    payload = json.loads(base64.b64decode(json.loads(index.read_bytes())["payload"], validate=True))
    for package in (stage / "packages").rglob("*.vsix"):
        target = live / package.relative_to(stage)
        target.parent.mkdir(parents=True, exist_ok=True)
        package.chmod(0o644)
        try:
            os.link(package, target)
        except FileExistsError:
            if digest(target) != digest(package):
                raise ValueError(f"immutable package collision at {target}")
    for extension in payload["extensions"]:
        for release in extension["versions"]:
            if not release["url"].startswith(BASE + "/packages/"):
                raise ValueError("unexpected package origin")
            verify(release["url"], release["sha256"])
    index.chmod(0o644)
    os.replace(index, live / "index.json")


class Releases:
    """One non-latest GitHub release per signed revision, with content-addressed assets."""

    def __init__(self):
        self.repo = os.environ["GITHUB_REPOSITORY"]
        self.token = os.environ.pop("GH_TOKEN")
        pages = json.loads(self.gh("api", "--paginate", "--slurp", f"repos/{self.repo}/releases?per_page=100"))
        self.revisions = set()
        self.packages = {}
        for page in pages:
            for release in page:
                match = re.fullmatch(r"registry-([1-9][0-9]*)", release["tag_name"])
                if not match:
                    continue
                revision = int(match[1])
                if release["draft"]:
                    raise ValueError(f"inspect unfinished registry draft {revision} before retrying")
                self.revisions.add(revision)
                for asset in release["assets"]:
                    if re.fullmatch(r"[a-f0-9]{64}\.vsix", asset["name"]):
                        self.packages[asset["name"][:-5]] = revision

    def gh(self, *args):
        return subprocess.check_output(["gh", *args], env=dict(os.environ, GH_TOKEN=self.token), timeout=300)

    def download(self, revision, name, path):
        self.gh("release", "download", f"registry-{revision}", "--repo", self.repo,
                "--pattern", name, "--output", str(path))

    def archive(self, stage, revision, commit):
        tag = f"registry-{revision}"
        assets = [stage / "index.json"]
        for package in (stage / "packages").rglob("*.vsix"):
            sha = digest(package)
            if sha not in self.packages:
                asset = stage / f"{sha}.vsix"
                os.link(package, asset)
                assets.append(asset)
        self.gh("release", "create", tag, "--repo", self.repo, "--target", commit,
                "--prerelease", "--latest=false", "--title", f"Extension registry {revision}",
                "--notes", f"Reviewed source {commit}\nIndex SHA-256 {digest(assets[0])}", *map(str, assets))
        for asset in assets:
            copy = stage / ("check-" + asset.name)
            self.download(revision, asset.name, copy)
            if digest(copy) != digest(asset):
                raise ValueError(f"GitHub asset mismatch: {asset.name}")


def verified(index, pin):
    return json.loads(subprocess.check_output([*GENERATOR, "verify-index", index, "rscode", pin]))


def restore(archive, stage, live, pin, minimum):
    """Use only the latest signed revision. Never infer freshness from the site cache."""
    latest = max(archive.revisions, default=0)
    if not latest or latest < minimum:
        raise ValueError("missing registry release or rollback")
    index = stage / "index.json"
    archive.download(latest, "index.json", index)
    catalog = verified(index, pin)
    if catalog["revision"] != latest:
        raise ValueError("registry tag and signed revision disagree")
    current = live / "index.json"
    if current.exists():
        previous = verified(current, pin)["revision"]
        if previous > latest or (previous == latest and current.read_bytes() != index.read_bytes()):
            raise ValueError("registry rollback or conflict")
    for item in catalog["extensions"]:
        for release in item["versions"]:
            sha = release["sha256"]
            relative = f"packages/{item['id']}/{release['version']}/universal.vsix"
            if (not re.fullmatch(r"packages/[a-z0-9-]+[.][a-z0-9-]+/[0-9]+[.][0-9]+[.][0-9]+/universal[.]vsix", relative)
                    or release["url"] != f"{BASE}/{relative}" or sha not in archive.packages):
                raise ValueError("missing or unexpected registry asset")
            target = live / relative
            if target.exists():
                if digest(target) != sha:
                    raise ValueError("conflicting site copy")
                continue
            package = stage / relative
            package.parent.mkdir(parents=True, exist_ok=True)
            archive.download(archive.packages[sha], f"{sha}.vsix", package)
            if digest(package) != sha:
                raise ValueError("GitHub package digest mismatch")
    return latest


def publish(output, live=Path("/srv/registry"), verify=verify_public):
    key = os.environ.pop("REGISTRY_SIGNING_KEY", "")
    archive = Releases()
    pin = os.environ["REGISTRY_PUBLIC_KEY"]
    index = live / "index.json"
    revision = int(os.environ["GITHUB_RUN_NUMBER"])
    recovery = os.environ.get("RESTORE_REVISION", "")
    files = list(output.glob("*.vsix"))
    if len(files) != int(bool(os.environ["EXTENSION"])):
        raise ValueError("unexpected artifact count")
    withdrawal = [os.environ[k] for k in ("WITHDRAW", "VERSION", "REASON")]
    with tempfile.TemporaryDirectory(dir=live) as scratch:
        stage = Path(scratch)
        latest = 0
        if archive.revisions or recovery:
            latest = restore(archive, stage, live, pin, int(recovery or 1))
            if recovery:
                if int(recovery) != latest or files or any(withdrawal):
                    raise ValueError("restore requires only the exact latest revision")
                deploy(stage, live, verify)
                return
        elif index.exists() or not files or os.environ.get("BOOTSTRAP") != "true":
            raise ValueError("missing GitHub registry history")
        for file in files:
            actual = digest(file)
            if actual != os.environ["EXPECTED_DIGEST"]:
                raise ValueError("artifact differs from approved build")
            print(os.environ["GITHUB_SHA"], file.name, actual, flush=True)
        sign(stage, revision, files, withdrawal, key)
        if verified(stage / "index.json", pin)["revision"] != revision:
            raise ValueError("unexpected signed revision")
        if revision > latest:
            archive.archive(stage, revision, os.environ["GITHUB_SHA"])
        deploy(stage, live, verify)


if __name__ == "__main__":
    output = Path("artifacts")
    if sys.argv[1:] == ["build"]:
        build(output, os.getenv("BASE_SHA"), os.getenv("AUTHOR"), os.getenv("EXTENSION"))
        files = sorted(output.glob("*.vsix"))
        if files:
            if os.getenv("EXTENSION") and os.getenv("GITHUB_OUTPUT"):
                with open(os.environ["GITHUB_OUTPUT"], "a") as out:
                    print("digest=" + digest(files[0]), file=out)
            with tempfile.TemporaryDirectory() as scratch:
                sign(Path(scratch), 1, files, [], secrets.token_hex(32))
    elif sys.argv[1:] == ["publish"]:
        publish(output)
    else:
        sys.exit("expected build or publish")
