"""Interactive installer for stable RSCode releases. Requires Python 3.10+."""

import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
from pathlib import Path
from urllib.request import urlopen

REPO = "rokartur/rscode"
WINGET_ID = "rokartur.RSCode"
MANAGERS = {"deb": "apt-get", "rpm": "dnf", "pacman": "pacman", "flatpak": "flatpak", "snap": "snap", "nix": "nix"}


# Match the site's Rust orange, with a close xterm palette fallback.
ORANGE = (
    "38;2;232;116;63"
    if os.getenv("COLORTERM") in ("truecolor", "24bit") or os.getenv("WT_SESSION")
    else "38;5;202"
)
BOLD_ORANGE = f"1;{ORANGE}"


def paint(text, style):
    if not sys.stdout.isatty() or "NO_COLOR" in os.environ or os.getenv("TERM") == "dumb":
        return text
    if os.name == "nt" and not (os.getenv("WT_SESSION") or os.getenv("TERM")):
        return text
    return f"\033[{style}m{text}\033[0m"


def glyph(symbol, fallback):
    return symbol if (sys.stdout.encoding or "").lower() == "utf-8" else fallback


def width():
    return max(20, min(76, shutil.get_terminal_size().columns - 1))


def heading():
    logo = paint(glyph("\u25e2\u25e4", "//"), BOLD_ORANGE)
    print(f"\n  {logo}  {paint('RSCode', BOLD_ORANGE)}  {paint('Stable', '2')}")
    print(paint("  " + glyph("\u2500", "-") * (width() - 2), "2"))


def status(label, message):
    style = {"Done": "1;32", "Verified": "32", "Error": "1;31", "Missing": "33"}.get(label, ORANGE)
    if label in ("Done", "Error"):
        print()
    prefix = f"  {label:<9} "
    if width() < 42:
        print(paint(prefix.rstrip(), style))
        prefix = "    "
    lines = textwrap.wrap(message, width() - len(prefix), break_on_hyphens=False) or [""]
    print(paint(prefix, style) + ("\n" + " " * len(prefix)).join(lines), flush=True)


def progress(received, total):
    ratio = min(1, received / total)
    suffix = f"  {ratio:4.0%}"
    if width() >= 52:
        suffix += f"  {received / 2**20:.1f} / {total / 2**20:.1f} MiB"
    indent = " " * (12 if width() >= 42 else 4)
    length = max(1, width() - len(indent + suffix))
    filled = int(length * ratio)
    bar = paint(glyph("\u2501", "#") * filled, ORANGE)
    track = paint(glyph("\u2500", "-") * (length - filled), "2")
    print(f"\r{indent}{bar}{track}{suffix}", end="", flush=True)


def architecture(machine):
    arch = {"x86_64": "x64", "amd64": "x64", "aarch64": "arm64", "arm64": "arm64"}
    if machine.lower() not in arch:
        raise ValueError(f"Unsupported CPU {machine}. RSCode requires x64 or ARM64.")
    return arch[machine.lower()]


class PacmanUnavailable(ValueError):
    """The latest stable release predates Arch packages."""


def download(directory, arch, kind):
    status("Release", "Checking GitHub for updates")
    with urlopen(f"https://api.github.com/repos/{REPO}/releases/latest", timeout=30) as response:
        release = json.load(response)
    tag = release["tag_name"]
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError("Unexpected RSCode release tag.")
    version = tag[1:]
    if kind == "exe":
        name = f"RSCodeUserSetup-{arch}-{version}.exe"
    elif kind == "zip":
        name = f"RSCode-{version}-darwin-{arch}.zip"
    else:
        name = f"RSCode-{version}-linux-{arch}.{kind}"
    asset = next((a for a in release["assets"] if a["name"] == name), {})
    if kind == "pacman" and not asset:
        raise PacmanUnavailable(f"No Arch package for {tag} on {arch}.")
    digest = asset.get("digest")
    if not digest or not re.fullmatch(r"sha256:[a-f0-9]{64}", digest):
        raise ValueError(f"Missing package or SHA-256 digest for {name}.")

    status("Download", name)
    package = directory / name
    checksum = hashlib.sha256()
    url = f"https://github.com/{REPO}/releases/download/{tag}/{name}"
    with urlopen(url, timeout=60) as response, package.open("xb") as stream:
        size = asset.get("size")
        while chunk := response.read(1024 * 1024):
            stream.write(chunk)
            checksum.update(chunk)
            if size and sys.stdout.isatty():
                progress(stream.tell(), size)
        if size and sys.stdout.isatty():
            print()
    if "sha256:" + checksum.hexdigest() != digest:
        raise ValueError(f"SHA-256 mismatch for {name}.")
    status("Verified", "SHA-256 matched")
    return package


def wait_for_install(process):
    if not sys.stdout.isatty() or os.getenv("TERM") == "dumb":
        return process.wait()
    frames = glyph("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏", "|/-\\")
    start = time.monotonic()
    frame = 0
    line = ""
    try:
        while True:
            try:
                return process.wait(timeout=0.12)
            except subprocess.TimeoutExpired:
                minutes, seconds = divmod(int(time.monotonic() - start), 60)
                indent = " " * (12 if width() >= 42 else 4)
                line = f"{indent}{frames[frame % len(frames)]}  {minutes:02}:{seconds:02}"
                print("\r" + paint(line, ORANGE), end="", flush=True)
                frame += 1
    finally:
        if line:
            print("\r" + " " * len(line) + "\r", end="", flush=True)


def execute(args, name):
    # A file keeps memory bounded even for verbose installers. Keep it only on failure.
    with (
        tempfile.TemporaryFile() as output,
        subprocess.Popen(
            args, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT
        ) as process,
    ):
        try:
            code = wait_for_install(process)
        except BaseException:
            process.kill()
            raise
        if code:
            output.seek(0)
            with tempfile.NamedTemporaryFile(prefix="rscode-", suffix=".log", delete=False) as log:
                shutil.copyfileobj(output, log)
            raise ValueError(f"{name} failed (exit {code}). See {log.name} for details.")


def run(*args):
    command = list(args[1:] if args[0] == "sudo" else args)
    tool = Path(command[0]).stem
    name = {"brew": "Homebrew", "winget": "WinGet", "scoop": "Scoop"}.get(tool, tool)
    if tool == "mv":
        status("Install", "Moving RSCode to Applications")
    elif tool == "scoop" and command[1] == "bucket":
        status("Scoop", "Adding the Extras bucket")
    else:
        status("Install", f"Installing RSCode with {name}")

    # Keep native transaction summaries and confirmation prompts visible.
    if tool in ("apt-get", "dnf", "pacman", "flatpak", "snap", "mv"):
        subprocess.run(args, check=True)
    else:
        execute(args, name)


def macos(arch):
    if shutil.which("brew"):
        run("brew", "install", "--cask", "rscode")
        return "Open RSCode from Applications."
    destination = Path("/Applications/RSCode.app")
    if os.path.lexists(destination):
        raise ValueError(f"{destination} already exists. Use Check for Updates in RSCode.")
    status("Method", "Homebrew unavailable. Installing the macOS ZIP in /Applications.")
    with tempfile.TemporaryDirectory() as tmp:
        package = download(Path(tmp), arch, "zip")
        app = Path(tmp) / "RSCode.app"
        status("Extract", "Unpacking RSCode")
        execute(["ditto", "-x", "-k", package, tmp], "Extraction")
        status("Verify", "Checking the app signature")
        execute(
            ["codesign", "--verify", "--deep", "--strict", app],
            "Signature verification",
        )
        prefix = [] if os.access(destination.parent, os.W_OK) else ["sudo"]
        run(*prefix, "mv", "-n", app, destination)
        if app.exists():
            raise ValueError(f"Could not move RSCode to {destination}.")
    return f"Open {destination}."


def downloads_folder():
    import winreg

    key = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders"
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as folders:
            value, _ = winreg.QueryValueEx(folders, "{374DE290-123F-4565-9164-39C4925E467B}")
            return Path(os.path.expandvars(value))
    except FileNotFoundError:
        return Path.home() / "Downloads"


def windows(arch):
    if shutil.which("winget"):
        status("WinGet", f"Checking for {WINGET_ID}")
        options = ["--id", WINGET_ID, "--exact", "--source", "winget"]
        if (
            subprocess.run(
                ["winget", "show", *options, "--disable-interactivity"],
                check=False,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ).returncode
            == 0
        ):
            run("winget", "install", *options, "--disable-interactivity")
            return "Open RSCode from Start."
        status("WinGet", "Package unavailable. Checking Scoop.")
    scoop = shutil.which("scoop")
    if scoop:
        buckets = subprocess.check_output(
            [scoop, "bucket", "list"],
            text=True,
            errors="replace",
            stderr=subprocess.DEVNULL,
        )
        if not re.search(r"(?im)^\s*extras\s", buckets):
            run(scoop, "bucket", "add", "extras")
        run(scoop, "install", "extras/rscode")
        return "Open RSCode from Start."
    folder = downloads_folder()
    status("Method", "Downloading Windows User Setup to Downloads")
    folder.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        package = download(Path(tmp), arch, "exe")
        destination = folder / package.name
        # Windows rename refuses to overwrite an existing installer.
        package.rename(destination)
    return f"Run {destination} to finish installation."


def linux_method(distro):
    name = distro.get("ID")
    version = distro.get("VERSION_ID", "").split(".")[0]
    minimum = {"debian": 13, "ubuntu": 24}.get(name)
    if minimum and version.isdecimal() and int(version) >= minimum:
        return "deb"
    if name == "arch" or "arch" in distro.get("ID_LIKE", "").split():
        return "pacman"
    return {"fedora": "rpm", "nixos": "nix"}.get(name)


def choose_method(*, include_pacman=True):
    print(paint("\n  Choose a package", BOLD_ORANGE))
    choices = [
        ("AppImage", "AppImage", "Local executable"),
        ("deb", "DEB", "Debian / Ubuntu"),
        ("rpm", "RPM", "Fedora"),
        ("pacman", "Pacman", "Arch Linux"),
        ("flatpak", "Flatpak", "Preview for this user"),
        ("snap", "Snap", "Preview with classic access"),
        ("nix", "Nix", "Profile with flakes"),
    ]
    print()
    if not include_pacman:
        choices = [choice for choice in choices if choice[0] != "pacman"]
    compact = width() < 42
    offset = 5 if compact else 16
    for index, (method, label, description) in enumerate(choices, 1):
        manager = MANAGERS.get(method)
        missing = manager and not shutil.which(manager)
        if missing:
            description = f"Requires {manager}"
        number = paint(str(index), "2" if missing else BOLD_ORANGE)
        title = paint(label if compact else f"{label:<9}", "2" if missing else "1")
        if compact:
            print(f"  {number}  {title}")
            indent = "     "
        else:
            indent = f"  {number}  {title}  "
        detail = textwrap.fill(description, width() - offset)
        detail = detail.replace("\n", "\n" + " " * offset)
        print(indent + (paint(detail, "2") if missing else detail))
    count = len(choices)
    prompt = f"1-{count} or q > " if width() < 30 else f"Select 1-{count} or q to quit > "
    while True:
        answer = input(paint(f"\n  {prompt}", BOLD_ORANGE)).strip().lower()
        if answer == "q":
            raise KeyboardInterrupt
        if len(answer) == 1 and answer.isdecimal() and 1 <= int(answer) <= len(choices):
            method = choices[int(answer) - 1][0]
            manager = MANAGERS.get(method)
            if not manager or shutil.which(manager):
                return method
            status("Missing", f"Install {manager} first or choose another package.")
        else:
            status("Error", f"Enter a number from 1 to {count} or q to quit.")


def linux(arch):
    try:
        distro = platform.freedesktop_os_release()
    except OSError:
        distro = {}
    status("Distro", distro.get("PRETTY_NAME", "Unknown Linux distribution"))
    method = linux_method(distro)
    if not method or not shutil.which(MANAGERS[method]):
        method = choose_method()
    try:
        return install_linux(arch, method)
    except PacmanUnavailable as error:
        status("Missing", str(error))
        return install_linux(arch, choose_method(include_pacman=False))


def install_linux(arch, method):
    manager = MANAGERS.get(method)
    status("Package", {"deb": "DEB", "rpm": "RPM", "pacman": "Pacman"}.get(method, method))
    if method == "nix":
        run("nix", "profile", "install", f"github:{REPO}")
        return "Run rscode to start."
    if method == "AppImage":
        status("Requires", "WebKitGTK 4.1, GTK 3 and OpenSSL 3")
        folder = Path.home() / ".local/bin"
        folder.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            package = download(Path(tmp), arch, method)
            package.chmod(0o755)
            destination = folder / "rscode"
            os.link(package, destination)
        return f"Run {destination} to start."
    with tempfile.TemporaryDirectory() as tmp:
        package = download(Path(tmp).resolve(), arch, method)
        if method == "flatpak":
            run(manager, "install", "--user", package)
            return "Run flatpak run io.github.rokartur.rscode to start."
        # Let apt's _apt sandbox traverse the directory and read the package.
        package.chmod(0o644)
        package.parent.chmod(0o711)
        prefix = [] if os.geteuid() == 0 else ["sudo"]
        if method == "pacman":
            run(*prefix, manager, "-U", package)
        else:
            flags = ["--classic", "--dangerous"] if method == "snap" else []
            run(*prefix, manager, "install", *flags, package)
    return "Run rscode to start."


def main():
    if sys.version_info < (3, 10):  # noqa: UP036 - downloaded outside the repo
        raise ValueError("The RSCode installer requires Python 3.10 or later.")
    system = platform.system()
    machine = platform.machine()
    if system == "Windows":
        machine = os.environ.get("PROCESSOR_ARCHITEW6432", machine)
    elif system == "Darwin" and subprocess.getoutput("sysctl -n hw.optional.arm64") == "1":
        machine = "arm64"
    arch = architecture(machine)
    heading()
    status("Platform", f"{'macOS' if system == 'Darwin' else system}  /  {arch}")
    handlers = {"Linux": linux, "Darwin": macos, "Windows": windows}
    if system not in handlers:
        raise ValueError(f"Unsupported operating system {system}.")
    if system != "Windows" and sys.argv[0] == "-" and not sys.stdin.isatty():
        # Keep prompts usable when the installer itself came from a pipe.
        with open("/dev/tty") as terminal:
            os.dup2(terminal.fileno(), 0)
    status("Done", handlers[system](arch))


if __name__ == "__main__":
    try:
        main()
    except (KeyboardInterrupt, EOFError):
        sys.exit("\n  Installation cancelled.")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        status("Error", str(error))
        sys.exit(1)
