# /// script
# requires-python = ">=3.11"
# dependencies = ["cryptography==46.0.5"]
# ///
"""Pack reviewed files without running extension code. Sign an existing or fresh registry."""
import argparse
import base64
import hashlib
import io
import json
import os
import posixpath
import re
import sys
import zipfile
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import urlsplit
from xml.etree import ElementTree as ET

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey

MAX_BYTES = 64 << 20
MAX_INDEX = 4 << 20
PART = r"[a-z0-9][a-z0-9-]*"
NUMBER = r"(?:0|[1-9][0-9]*)"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def encode(data):
    return base64.b64encode(data).decode("ascii")


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def manifest(files):
    m = json.loads(files["package.json"])
    for field in ("publisher", "name"):
        require(re.fullmatch(PART, m[field]), field)
    require(re.fullmatch(rf"{NUMBER}(\.{NUMBER}){{2}}", m["version"]), "version")
    require(re.fullmatch(rf">={NUMBER}(\.{NUMBER}){{3}}", m["engines"]["rscode"]), "engine")
    require(m["engines"]["vscode"] and m["license"] and files["LICENSE"] and files["README.md"], "missing metadata")
    require(m.get("packageType", "vsix") == "vsix" and "browser" not in m and "runtime" not in m, "unsupported type")
    require(m.get("targetPlatform", "universal") == "universal" and "__metadata" not in m, "unexpected package metadata")
    require("main" not in m or "rscodeWasm" not in m, "ambiguous runtime")

    def entry(path, suffix):
        path = path.removeprefix("./")
        require(path.endswith(suffix) and path in files, "missing entry")
        return files[path]

    if "main" in m:
        entry(m["main"], (".js", ".cjs"))
    if "rscodeWasm" in m:
        w = m["rscodeWasm"]
        require(w["apiVersion"] == "1.0.0" and w["capabilities"] == ["commands"], "unsupported API")
        entry(w["main"], ".wasm")
    if "icon" in m:
        require(m["icon"].removeprefix("./") in files, "missing icon")
    checked = set()
    for theme in m.get("contributes", {}).get("themes", []):
        path = theme["path"].removeprefix("./")
        chain = set()
        while path not in checked:
            require(path not in chain, "cyclic theme include")
            chain.add(path)
            colors = json.loads(entry(path, ".json"))
            if "include" not in colors:
                break
            path = posixpath.normpath(posixpath.join(posixpath.dirname(path), colors["include"]))
        checked.update(chain)
    require(all(isinstance(m[k], str) for k in ("displayName", "description")), "metadata")
    categories = m.get("categories", [])
    require(isinstance(categories, list) and all(isinstance(c, str) for c in categories), "categories")
    for field in ("extensionDependencies", "extensionPack"):
        ids = m.get(field, [])
        require(isinstance(ids, list) and len(ids) == len(set(ids)), field)
        require(all(re.fullmatch(rf"{PART}\.{PART}", item) for item in m.get(field, [])), field)
    return m


def metadata(m):
    root = ET.Element("PackageManifest", Version="2.0.0", xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011")
    meta = ET.SubElement(root, "Metadata")
    ET.SubElement(meta, "Identity", Id=m["name"], Publisher=m["publisher"], Version=m["version"], Language="en-US")
    ET.SubElement(meta, "DisplayName").text = m["displayName"]
    ET.SubElement(meta, "Description").text = m["description"]
    ET.SubElement(ET.SubElement(meta, "Properties"), "Property", Id="Microsoft.VisualStudio.Code.Engine", Value=m["engines"]["vscode"])
    ET.SubElement(ET.SubElement(root, "Installation"), "InstallationTarget", Id="Microsoft.VisualStudio.Code")
    ET.SubElement(root, "Dependencies")
    ET.SubElement(ET.SubElement(root, "Assets"), "Asset", Type="Microsoft.VisualStudio.Code.Manifest", Path="extension/package.json", Addressable="true")
    return ET.tostring(root, encoding="utf-8", xml_declaration=True)


def pack(source):
    files = {}
    total = 0
    for path in sorted(source.rglob("*"), key=lambda p: p.as_posix()):
        name = path.relative_to(source)
        require(not path.is_symlink(), "symlink")
        if path.is_dir() or any(p.startswith(".") or p in ("node_modules", "target") for p in name.parts):
            continue
        require(path.is_file(), "regular files only")
        total += path.stat().st_size
        require(total <= MAX_BYTES, "oversized extension")
        files[name.as_posix()] = path.read_bytes()
    m = manifest(files)
    types = ET.Element("Types", xmlns="http://schemas.openxmlformats.org/package/2006/content-types")
    entries = {"extension/" + name: data for name, data in files.items()}
    entries["extension.vsixmanifest"] = metadata(m)
    for name in entries:
        ET.SubElement(types, "Override", PartName="/" + name, ContentType="text/xml" if name.endswith("vsixmanifest") else "application/octet-stream")
    entries["[Content_Types].xml"] = ET.tostring(types)
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as archive:
        for name, data in entries.items():
            info = zipfile.ZipInfo(name)
            info.create_system = 3
            archive.writestr(info, data)
    data = buf.getvalue()
    inspect(data)
    return data


def inspect(data):
    require(len(data) <= MAX_BYTES, "oversized package")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        rows = archive.infolist()
        require(len(rows) <= 4096 and sum(i.file_size for i in rows) <= MAX_BYTES, "archive size")
        require(len({i.filename.casefold() for i in rows}) == len(rows), "duplicate path")
        files = {}
        for row in rows:
            name = row.filename
            if name in ("extension.vsixmanifest", "[Content_Types].xml"):
                continue
            require(name.startswith("extension/") and not re.search(r"[\\:\x00-\x1f]", name)
                    and all(p not in ("", ".", "..") for p in name.split("/")), "path")
            files[name[10:]] = archive.read(row)
        m = manifest(files)
        require(archive.read("extension.vsixmanifest") == metadata(m), "manifest mismatch")
        return m, files


def verified_index(index, registry, public):
    require(index.stat().st_size <= MAX_INDEX, "oversized index")
    envelope = json.loads(index.read_bytes())
    payload = base64.b64decode(envelope["payload"], validate=True)
    public.verify(base64.b64decode(envelope["signature"], validate=True), payload)
    catalog = json.loads(payload)
    require(envelope["keyId"] == digest(public.public_bytes_raw()) and catalog["registryId"] == registry
            and catalog["schemaVersion"] == 1, "wrong registry")
    return catalog


def sign(directory, registry, base, revision, packages, withdraw=None):
    url = urlsplit(base)
    require(url.scheme == "https" and url.hostname and not (url.username or url.query or url.fragment or base.endswith("/")), "HTTPS base")
    require(re.fullmatch(PART, registry) and 0 < revision < 2**53, "identity or revision")
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(os.environ["REGISTRY_SIGNING_KEY"]))
    public = key.public_key()
    key_id = digest(public.public_bytes_raw())
    index = directory / "index.json"
    catalog = dict(schemaVersion=1, registryId=registry, revision=0, extensions=[])
    if index.exists():
        catalog = verified_index(index, registry, public)
    require(revision >= catalog["revision"], "rollback")
    entries = {item["id"]: item for item in catalog["extensions"]}
    seen = set()
    pending = []
    for path in packages:
        require(path.stat().st_size <= MAX_BYTES, "package size")
        data = path.read_bytes()
        m, files = inspect(data)
        name = m["publisher"] + "." + m["name"]
        version = m["version"]
        require((name, version) not in seen, "duplicate release")
        seen.add((name, version))
        require(all((w["id"], w["version"]) != (name, version) for w in catalog.get("withdrawals", [])), "withdrawn")
        relative = f"packages/{name}/{version}/universal.vsix"
        release = dict(version=version, packageType="vsix", engines={"rscode": m["engines"]["rscode"]},
                       targetPlatform="universal", preRelease=False, url=f"{base}/{relative}",
                       sha256=digest(data), signature=encode(key.sign(data)), readme=files["README.md"].decode())
        if "CHANGELOG.md" in files:
            release["changelog"] = files["CHANGELOG.md"].decode()
        if "main" in m or "rscodeWasm" in m:
            release["runtime"] = "javascript" if "main" in m else "wasm"
        for field, attr in [("extensionDependencies", "dependencies"), ("extensionPack", "extensionPack")]:
            if field in m:
                release[attr] = m[field]
        item = entries.setdefault(name, dict(id=name, versions=[]))
        old = next((v for v in item["versions"] if v["version"] == version), None)
        if old:
            require(old == release, "immutable release")
        else:
            require(revision > catalog["revision"], "revision conflict")
            item.update(displayName=m["displayName"], description=m["description"], categories=m.get("categories", []))
            item["versions"].append(release)
        dest = directory / relative
        if dest.exists():
            require(dest.read_bytes() == data, "immutable package")
        else:
            pending.append((path, dest, release["sha256"]))
    if withdraw:
        name, version, reason = withdraw
        record = dict(id=name, version=version, reason=reason)
        if record not in catalog.setdefault("withdrawals", []):
            require(reason.strip() and revision > catalog["revision"], "reason or revision")
            versions = entries[name]["versions"]
            versions.remove(next(v for v in versions if v["version"] == version))
            catalog["withdrawals"].append(record)
    retry = revision == catalog["revision"]
    expires = datetime.now(timezone.utc) + timedelta(days=30)
    catalog.update(revision=revision, expiresAt=expires.strftime("%Y-%m-%dT%H:%M:%SZ"),
                   extensions=[item for item in entries.values() if item["versions"]])
    payload = canonical(catalog)
    data = canonical(dict(keyId=key_id, payload=encode(payload), signature=encode(key.sign(payload))))
    require(len(data) <= MAX_INDEX, "oversized index")
    for source, dest, expected in pending:
        package = source.read_bytes()
        require(digest(package) == expected, "input changed during publication")
        dest.parent.mkdir(parents=True, exist_ok=True)
        with dest.open("xb") as output:
            output.write(package)
    if retry:
        return
    directory.mkdir(parents=True, exist_ok=True)
    temp = index.with_suffix(".tmp")
    temp.write_bytes(data)
    temp.replace(index)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("pack")
    build.add_argument("source", type=Path)
    build.add_argument("output", type=Path)
    publish = commands.add_parser("sign")
    publish.add_argument("directory", type=Path)
    publish.add_argument("registry")
    publish.add_argument("base")
    publish.add_argument("revision", type=int)
    publish.add_argument("packages", nargs="*", type=Path)
    publish.add_argument("--withdraw", nargs=3)
    verify = commands.add_parser("verify-index")
    verify.add_argument("index", type=Path)
    verify.add_argument("registry")
    verify.add_argument("public_key")
    args = parser.parse_args()
    if args.command == "verify-index":
        public = Ed25519PublicKey.from_public_bytes(bytes.fromhex(args.public_key))
        sys.stdout.buffer.write(canonical(verified_index(args.index, args.registry, public)))
    elif args.command == "pack":
        args.output.write_bytes(pack(args.source))
    else:
        sign(args.directory, args.registry, args.base, args.revision, args.packages, args.withdraw)
