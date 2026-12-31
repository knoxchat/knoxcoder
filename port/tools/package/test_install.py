import hashlib
import io
import json
import os
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

script = Path(__file__).resolve().parents[3] / "site/install.py"
installer = runpy.run_path(str(script))["main"].__globals__


class InstallerTest(unittest.TestCase):
    def setUp(self):
        self.run = Mock()
        self.download = Mock()
        self.addCleanup(patch.stopall)
        patch.dict(installer, run=self.run, download=self.download, status=Mock()).start()
        self.which = patch("shutil.which", side_effect=lambda command: command).start()

    def test_platforms(self):
        for cpu in ("x86_64", "AMD64"):
            self.assertEqual(installer["architecture"](cpu), "x64")
        for cpu in ("aarch64", "ARM64"):
            self.assertEqual(installer["architecture"](cpu), "arm64")
        with self.assertRaises(ValueError):
            installer["architecture"]("armv7l")
        for name, version, method in (
            ("ubuntu", "24.04", "deb"),
            ("debian", "13", "deb"),
            ("fedora", "44", "rpm"),
            ("nixos", "26.05", "nix"),
            ("ubuntu", "22.04", None),
            ("arch", "", "pacman"),
        ):
            distro = {"ID": name, "VERSION_ID": version}
            self.assertEqual(installer["linux_method"](distro), method)

    def test_brew(self):
        installer["macos"]("arm64")
        self.run.assert_called_once_with("brew", "install", "--cask", "rscode")
        self.download.assert_not_called()

    @patch("os.path.lexists", return_value=False)
    @patch("os.access", return_value=True)
    def test_mac_zip(self, access, exists):
        execute = Mock()
        patch.dict(installer, execute=execute).start()
        self.which.side_effect = lambda command: None
        installer["macos"]("arm64")
        tmp, arch, kind = self.download.call_args.args
        self.assertEqual((arch, kind), ("arm64", "zip"))
        self.assertEqual(execute.call_args_list[0].args[0][0], "ditto")
        self.assertEqual(execute.call_args_list[1].args[0][0], "codesign")
        self.run.assert_called_once_with(
            "mv", "-n", tmp / "RSCode.app", Path("/Applications/RSCode.app")
        )

    @patch("subprocess.run")
    @patch("subprocess.check_output", return_value="main\n")
    def test_winget_then_scoop(self, buckets, execute):
        execute.return_value.returncode = 0
        installer["windows"]("x64")
        self.assertEqual(self.run.call_args.args[:2], ("winget", "install"))
        buckets.assert_not_called()
        self.run.reset_mock()
        execute.return_value.returncode = 1
        installer["windows"]("x64")
        self.assertEqual(
            self.run.call_args_list,
            [call("scoop", "bucket", "add", "extras"), call("scoop", "install", "extras/rscode")],
        )
        self.download.assert_not_called()

    def test_windows_download_only(self):
        self.which.side_effect = lambda command: None

        def setup(directory, arch, kind):
            self.assertEqual((arch, kind), ("x64", "exe"))
            path = directory / "setup.exe"
            path.touch()
            return path

        self.download.side_effect = setup
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.dict(installer, downloads_folder=lambda: Path(tmp)),
        ):
            installer["windows"]("x64")
            self.assertTrue((Path(tmp) / "setup.exe").is_file())
            self.run.assert_not_called()

    @patch("platform.freedesktop_os_release", return_value={"ID": "unknown"}, create=True)
    @patch("builtins.input", side_effect=["invalid", "5"])
    def test_linux_menu(self, prompt, distro):
        installer["linux"]("arm64")
        self.run.assert_called_once_with("flatpak", "install", "--user", self.download.return_value)

    @patch("platform.freedesktop_os_release", return_value={"ID_LIKE": "arch linux"}, create=True)
    @patch("os.geteuid", return_value=1000, create=True)
    def test_pacman(self, uid, distro):
        installer["linux"]("arm64")
        self.assertEqual(self.download.call_args.args[1:], ("arm64", "pacman"))
        self.run.assert_called_once_with("sudo", "pacman", "-U", self.download.return_value)

    @patch("platform.freedesktop_os_release", return_value={"ID": "fedora"}, create=True)
    @patch("os.geteuid", return_value=1000, create=True)
    def test_linux_native(self, uid, distro):
        installer["linux"]("arm64")
        self.run.assert_called_once_with("sudo", "dnf", "install", self.download.return_value)


class WrapperTest(unittest.TestCase):
    def test_command_output_only_saved_on_failure(self):
        with (
            tempfile.TemporaryDirectory() as folder,
            patch("tempfile.tempdir", folder),
            patch("sys.stdout", new_callable=io.StringIO) as output,
        ):
            command = [
                sys.executable,
                "-c",
                "import sys; print('out'); print('err', file=sys.stderr)",
            ]
            installer["execute"](command, "Homebrew")
            self.assertEqual(list(Path(folder).iterdir()), [])
            command[-1] += "; sys.exit(7)"
            with self.assertRaisesRegex(ValueError, "Homebrew failed") as failure:
                installer["execute"](command, "Homebrew")
            (log,) = Path(folder).iterdir()
            self.assertIn(str(log), str(failure.exception))
            self.assertCountEqual(log.read_text().splitlines(), ["out", "err"])
            self.assertEqual(output.getvalue(), "")

    @patch.dict(os.environ, {"TERM": "xterm", "NO_COLOR": "1"})
    @patch("sys.stdout", new_callable=io.StringIO)
    def test_brew_spinner(self, output):
        output.isatty = lambda: True
        with patch("subprocess.Popen") as popen:
            process = popen.return_value.__enter__.return_value
            process.wait.side_effect = [subprocess.TimeoutExpired("brew", 1), 0]
            installer["run"]("brew", "install", "--cask", "rscode")
            self.assertEqual(popen.call_args.kwargs["stderr"], subprocess.STDOUT)
        self.assertIn("Installing RSCode with Homebrew", output.getvalue())
        self.assertIn("00:00", output.getvalue())
        self.assertTrue(output.getvalue().endswith("\r"))


class TerminalTest(unittest.TestCase):
    @patch.dict(os.environ, {"TERM": "xterm-256color"}, clear=True)
    @patch("sys.stdout", new_callable=io.StringIO)
    def test_orange_accents(self, output):
        output.isatty = lambda: True
        installer["heading"]()
        installer["status"]("Download", "RSCode")
        installer["progress"](1, 2)
        orange = installer["ORANGE"]
        self.assertIn(orange, ("38;2;232;116;63", "38;5;202"))
        self.assertIn(f"\033[1;{orange}mRSCode", output.getvalue())
        self.assertEqual(output.getvalue().count(f"\033[{orange}m"), 2)
        output.isatty = lambda: False
        self.assertEqual(installer["paint"]("RSCode", orange), "RSCode")

    @patch.dict(os.environ, {"NO_COLOR": "1"})
    @patch("shutil.which", return_value=None)
    @patch("builtins.input", return_value="1")
    def test_terminal_widths(self, prompt, which):
        for columns in (32, 60, 100):
            with (
                patch.dict(os.environ, {"COLUMNS": str(columns)}),
                patch("sys.stdout", new_callable=io.StringIO) as output,
            ):
                output.isatty = lambda: True
                installer["heading"]()
                installer["status"]("Download", "RSCode-1.151.0.1-linux-arm64.AppImage")
                installer["progress"](50 * 2**20, 100 * 2**20)
                installer["choose_method"]()
                result = output.getvalue()
                self.assertNotIn("\033", result)
                self.assertIn("Requires apt-get", result)
                self.assertIn("50%", result)
                self.assertEqual("MiB" in result, columns >= 60)
                for line in result.splitlines():
                    self.assertLess(len(line), columns)


class DownloadTest(unittest.TestCase):
    @patch("platform.freedesktop_os_release", return_value={"ID": "arch"}, create=True)
    @patch("shutil.which", side_effect=lambda command: command)
    @patch("builtins.input", return_value="q")
    @patch("sys.stdout", new_callable=io.StringIO)
    def test_arch_without_pacman_asset(self, output, prompt, which, distro):
        release = {"tag_name": "v1.151.0.1", "assets": []}
        fetch = Mock(return_value=io.BytesIO(json.dumps(release).encode()))
        with patch.dict(installer, urlopen=fetch), self.assertRaises(KeyboardInterrupt):
            installer["linux"]("arm64")
        self.assertIn("Choose a package", output.getvalue())
        self.assertNotIn("Arch Linux", output.getvalue())
        fetch.assert_called_once()

    def test_release_names_and_digest(self):
        for kind, filename in (
            ("exe", "RSCodeUserSetup-arm64-1.151.0.1.exe"),
            ("zip", "RSCode-1.151.0.1-darwin-arm64.zip"),
            ("deb", "RSCode-1.151.0.1-linux-arm64.deb"),
            ("pacman", "RSCode-1.151.0.1-linux-arm64.pacman"),
        ):
            for digest in (None, "0" * 64, hashlib.sha256(b"test").hexdigest()):
                asset = {"name": filename, "digest": "sha256:" + digest if digest else None}
                release = {"tag_name": "v1.151.0.1", "assets": [asset]}
                fetch = Mock(
                    side_effect=[io.BytesIO(json.dumps(release).encode()), io.BytesIO(b"test")]
                )
                with tempfile.TemporaryDirectory() as tmp, patch.dict(installer, urlopen=fetch):
                    if digest == hashlib.sha256(b"test").hexdigest():
                        path = installer["download"](Path(tmp), "arm64", kind)
                        self.assertEqual(path.name, filename)
                    else:
                        with self.assertRaises(ValueError):
                            installer["download"](Path(tmp), "arm64", kind)
                        self.assertEqual(fetch.call_count, 2 if digest else 1)


if __name__ == "__main__":
    unittest.main()
