"""Run with uv run --with cryptography==46.0.5 python -B port/tools/extensions/registry_test.py."""
import base64
import io
import zipfile
import json
import os
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from cryptography.exceptions import InvalidSignature
from registry import Ed25519PrivateKey, digest, inspect, pack, sign

ROOT = Path(__file__).resolve().parents[3]


class Registry(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.source = self.root / "extension"
        shutil.copytree(ROOT / "extensions/rscode-theme", self.source)
        self.out = self.root / "store"
        self.index = self.out / "index.json"
        self.key = Ed25519PrivateKey.generate()
        self.enterContext(patch.dict(os.environ, REGISTRY_SIGNING_KEY=self.key.private_bytes_raw().hex()))
        self.vsix = self.root / "theme.vsix"
        self.vsix.write_bytes(pack(self.source))

    def publish(self, revision, *packages, withdraw=None):
        sign(self.out, "example", "https://example.org/registry", revision, packages, withdraw)

    def verify(self):
        envelope = json.loads(self.index.read_bytes())
        payload = base64.b64decode(envelope["payload"])
        public = self.key.public_key()
        self.assertEqual(envelope["keyId"], digest(public.public_bytes_raw()))
        public.verify(base64.b64decode(envelope["signature"]), payload)
        versions = json.loads(payload)["extensions"][0]["versions"]
        for v in versions:
            data = (self.out / v["url"].split("/registry/")[1]).read_bytes()
            public.verify(base64.b64decode(v["signature"]), data)
            self.assertEqual(digest(data), v["sha256"])
            self.assertEqual(inspect(data)[0]["version"], v["version"])
        return [v["version"] for v in versions]

    def test_rscode_themes_ship_all_palettes_and_inherited_syntax(self):
        manifest, files = inspect(self.vsix.read_bytes())
        self.assertEqual(manifest["displayName"], "RSCode Themes")
        themes = manifest["contributes"]["themes"]
        self.assertEqual([theme["label"] for theme in themes], [
            "RSCode Cursor Dark", "RSCode Graphite", "RSCode Glacier",
            "RSCode Ember", "RSCode Dusk", "RSCode Neon Night",
        ])
        self.assertTrue(files[manifest["icon"]].startswith(b"\x89PNG"))
        syntax = self.source / "themes/cursor-dark-syntax.json"
        syntax.unlink()
        with self.assertRaisesRegex(ValueError, "missing entry"):
            pack(self.source)
        syntax.write_text('{"include":"./better-v-cursor-dark-theme.json"}')
        with self.assertRaisesRegex(ValueError, "cyclic theme include"):
            pack(self.source)

    def test_upgrade_refresh_and_withdraw(self):
        self.assertEqual(pack(self.source), self.vsix.read_bytes())
        self.publish(1, self.vsix)
        self.assertEqual(self.verify(), ["1.0.0"])
        original = self.index.read_bytes()
        self.publish(1, self.vsix)
        self.assertEqual(original, self.index.read_bytes())
        manifest = self.source / "package.json"
        manifest.write_text(manifest.read_text().replace("1.0.0", "2.0.0"))
        self.vsix.write_bytes(pack(self.source))
        self.publish(2, self.vsix)
        self.assertEqual(self.verify(), ["1.0.0", "2.0.0"])
        self.publish(3)
        self.publish(4, withdraw=["rscode.theme", "2.0.0", "regression"])
        self.assertEqual(self.verify(), ["1.0.0"])
        with self.assertRaisesRegex(ValueError, "withdrawn"):
            self.publish(5, self.vsix)

    def test_reject_replacement_duplicate_rollback_and_wrong_key(self):
        self.publish(2, self.vsix)
        original = self.index.read_bytes()
        with self.assertRaisesRegex(ValueError, "duplicate"):
            self.publish(3, self.vsix, self.vsix)
        with self.assertRaisesRegex(ValueError, "rollback"):
            self.publish(1)
        (self.source / "README.md").write_text("different")
        self.vsix.write_bytes(pack(self.source))
        with self.assertRaisesRegex(ValueError, "immutable"):
            self.publish(3, self.vsix)
        os.environ["REGISTRY_SIGNING_KEY"] = Ed25519PrivateKey.generate().private_bytes_raw().hex()
        with self.assertRaises(InvalidSignature):
            self.publish(3)
        self.assertEqual(original, self.index.read_bytes())

    def test_conflicting_entry_points_and_types(self):
        path = self.source / "package.json"
        m = json.loads(path.read_bytes())
        for fields in [dict(packageType="other"), dict(main="a.js", rscodeWasm={}), dict(version="01.0.0"), dict(categories="Themes"),
                       dict(extensionDependencies=["pub.foo", "pub.foo"])]:
            path.write_text(json.dumps(m | fields))
            with self.assertRaises(ValueError):
                pack(self.source)

    def test_packed_manifest_mismatch(self):
        buf = io.BytesIO()
        with zipfile.ZipFile(self.vsix) as archive, zipfile.ZipFile(buf, "w") as edited:
            for name in archive.namelist():
                data = archive.read(name)
                if name == "extension/package.json":
                    data = data.replace(b"1.0.0", b"2.0.0")
                edited.writestr(name, data)
        self.vsix.write_bytes(buf.getvalue())
        with self.assertRaisesRegex(ValueError, "manifest mismatch"):
            self.publish(1, self.vsix)
        self.assertFalse(self.index.exists())

    def test_example(self):
        example = json.loads((ROOT / "registry/example.json").read_bytes())
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
        public = Ed25519PublicKey.from_public_bytes(bytes.fromhex(example["publicKey"]))
        envelope = example["envelope"]
        public.verify(base64.b64decode(envelope["signature"]), base64.b64decode(envelope["payload"]))
        version = json.loads(base64.b64decode(envelope["payload"]))["extensions"][0]["versions"][0]
        with tempfile.TemporaryDirectory() as folder:
            for name, text in example["files"].items():
                path = Path(folder) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(text.encode())
            data = pack(Path(folder))
            self.assertEqual(digest(data), version["sha256"])
            public.verify(base64.b64decode(version["signature"]), data)


if __name__ == "__main__":
    unittest.main()
