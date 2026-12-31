<h1 align="center">
  <img src="port/assets/readme-banner.png" alt="RSCode — Visual Studio Code, rebuilt in Rust" width="100%">
</h1>

<p align="center">
  <a href="#download"><b>Download</b></a>
  &nbsp;·&nbsp;
  <a href="#benchmark">Benchmark</a>
  &nbsp;·&nbsp;
  <a href="#coverage">Coverage</a>
  &nbsp;·&nbsp;
  <a href="#translation">Translation</a>
  &nbsp;·&nbsp;
  <a href="#cost"><b>Cost</b></a>
  &nbsp;·&nbsp;
  <a href="#build">Build</a>
  &nbsp;·&nbsp;
  <a href="#sponsor-rscode"><b>Sponsor RSCode</b></a>
</p>

<p align="center">
  Use your VS Code settings, shortcuts and extensions on macOS, Linux and Windows.
</p>

## Benchmark

[Compare RSCode with VS Code and Zed in the latest release notes](https://github.com/rokartur/rscode/releases/latest).

![RSCode editing its own Rust source in the Dark Modern theme](port/assets/readme-editor.png)

## Sponsor RSCode

Does your team use RSCode or build extensions for VS Code? [Sponsor RSCode on GitHub](https://github.com/sponsors/rokartur) to help test extensions, catch performance regressions and ship releases for macOS, Linux and Windows.

GitHub recorded over 27,000 downloads of [RSCode 1.151.0.4 packages](https://github.com/rokartur/rscode/releases/tag/v1.151.0.4), including updates. You can follow the work in the [compatibility ledger](port/ledger.md) and [release notes](https://github.com/rokartur/rscode/releases/latest).

[Compare monthly sponsorships](https://rscode.app/sponsors/) · [Individual ($10)](https://github.com/sponsors/rokartur/sponsorships?tier_id=186546) supports testing and packaging. [Team ($100)](https://github.com/sponsors/rokartur/sponsorships?tier_id=700038) includes a linked team name here. [Company ($500)](https://github.com/sponsors/rokartur/sponsorships?tier_id=700039) includes a linked logo here.

[Contact me on LinkedIn](https://linkedin.com/in/rokartur/en) to discuss a sponsorship or share your company URL and logo.

### CodeRabbit Review Sponsor

<a href="https://www.coderabbit.ai/">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="port/assets/coderabbit-reverse-white.svg">
    <img src="port/assets/coderabbit-primary-black.svg" alt="CodeRabbit" width="220">
  </picture>
</a>

## Coverage

<!-- coverage:start -->
![661 of 685 items done. 419 of the 442 parts of VS Code 1.151.0 the port covers match upstream 1:1.](port/assets/coverage.svg)

The [ledger](port/ledger.md) tracks 442 parts and 243 milestone tasks. 1 work item is still open: 1 for Windows. A part matches VS Code 1:1 when upstream tests or a named check against VS Code pass. The count excludes 156 parts left out by design.

<details><summary>23 parts with open gaps · Area and milestone details</summary>

Each part counts once, even when several issues describe its gaps.

- `workbench/contrib/webview` · 9 gaps · [#595](https://github.com/rokartur/rscode/issues/595), [#414](https://github.com/rokartur/rscode/issues/414), [#402](https://github.com/rokartur/rscode/issues/402), [#864](https://github.com/rokartur/rscode/issues/864), [#366](https://github.com/rokartur/rscode/issues/366)
- `extension/typescript-language-features` · 7 gaps · [#422](https://github.com/rokartur/rscode/issues/422)
- `editor/browser` · 5 gaps · [#526](https://github.com/rokartur/rscode/issues/526), [#477](https://github.com/rokartur/rscode/issues/477), [#1297](https://github.com/rokartur/rscode/issues/1297), [#420](https://github.com/rokartur/rscode/issues/420)
- `workbench/parts/titlebar` · 4 gaps · [#282](https://github.com/rokartur/rscode/issues/282), [#564](https://github.com/rokartur/rscode/issues/564)
- `workbench/contrib/terminal` · 3 gaps · [#897](https://github.com/rokartur/rscode/issues/897)
- `workbench/contrib/codeEditor` · 2 gaps · [#370](https://github.com/rokartur/rscode/issues/370), [#326](https://github.com/rokartur/rscode/issues/326)
- `workbench/parts/editor` · 2 gaps · [#601](https://github.com/rokartur/rscode/issues/601)
- `workbench/services/views` · 2 gaps · [#464](https://github.com/rokartur/rscode/issues/464), [#634](https://github.com/rokartur/rscode/issues/634)
- `mainthread/MainThreadTextEditors` · 1 gap · [#601](https://github.com/rokartur/rscode/issues/601)
- `mainthread/MainThreadTreeViews` · 1 gap · [#241](https://github.com/rokartur/rscode/issues/241)
- `platform/dialogs` · 1 gap · [#394](https://github.com/rokartur/rscode/issues/394)
- `platform/environment` · 1 gap · [#352](https://github.com/rokartur/rscode/issues/352)
- `platform/files` · 1 gap · [#301](https://github.com/rokartur/rscode/issues/301)
- `platform/window` · 1 gap · [#393](https://github.com/rokartur/rscode/issues/393)
- `seam/bun-runtime` · 1 gap · [#226](https://github.com/rokartur/rscode/issues/226)
- `workbench/contrib/markers` · 1 gap
- `workbench/contrib/scm` · 1 gap
- `workbench/contrib/testing` · 1 gap · [#466](https://github.com/rokartur/rscode/issues/466)
- `workbench/parts/views` · 1 gap · [#452](https://github.com/rokartur/rscode/issues/452)
- `workbench/services/contextmenu` · 1 gap · [#716](https://github.com/rokartur/rscode/issues/716)
- `workbench/services/history` · 1 gap · [#173](https://github.com/rokartur/rscode/issues/173)
- `workbench/services/storage` · 1 gap · [#240](https://github.com/rokartur/rscode/issues/240)
- `workbench/services/textfile` · 1 gap · [#719](https://github.com/rokartur/rscode/issues/719)

**Parts by area**

- Built-in extensions: languages, themes, Git, Markdown, npm · 89 verified, 1 with gaps, 6 left out
- Workbench features: debug, Git, terminal, search, settings, extensions view · 67 verified, 6 with gaps, 34 left out
- Platform services: files, configuration, keybindings, windows, updates · 65 verified, 4 with gaps, 43 left out
- Workbench services: editors, views, layout, themes, storage · 62 verified, 5 with gaps, 30 left out
- Extension API: the calls extensions make into the editor · 57 verified, 2 with gaps, 31 left out
- Editor features: find, folding, suggest, hover, multi-cursor · 57 verified, 0 with gaps, 3 left out
- Window parts: title bar, activity bar, side bar, panel, status bar · 9 verified, 3 with gaps, 2 left out
- Extension host: runs unmodified VS Code extensions · 6 verified, 1 with gaps, 0 left out
- Whole-app checks: look, memory, no telemetry, Open VSX gallery · 5 verified, 0 with gaps, 0 left out
- Text editor core: model, view, cursor · 1 verified, 1 with gaps, 2 left out
- Port-only features: settings import from VS Code · 1 verified, 0 with gaps, 0 left out
- Base library · 0 verified, 0 with gaps, 5 left out

**Milestone tasks**

- M24 Windows · 36 of 37 done
- M23 Linux · 41 of 41 done
- M21 uplift · 54 of 54 done
- M29 uplift · 72 of 72 done
- M33 uplift · 39 of 39 done

</details>
<!-- coverage:end -->

Left out on purpose: AI features, Microsoft services, telemetry, remote and tunnels, by decision ([port/notes.md](port/notes.md)), and upstream's test infrastructure and the Electron process, IPC and DOM layers the native app replaces.

## Translation

<!-- translation:start -->
![RSCode checks the language pack at 7309 of 7866 detected UI sites.](port/assets/translation.svg)

A command in the palette and the same command in a menu count separately. Of 5669 distinct English messages, 5481 have at least one lookup. A pack entry can keep the English wording.

<details><summary>Language packs and counting method</summary>

The [offline inventory](port/tools/translation/readme-translation.ts) compares the core UI with VS Code 1.151.0. It skips extension text and parts marked removed or inapplicable. It flags 557 possible missing lookups and excludes 2363 unmatched strings pending review. Run `bun port/tools/translation/readme-translation.ts --inventory` to see each use.

- 中文(繁體) (`zh-tw`, v1.148.0) · 7217 of 7309 sites
- 中文(简体) (`zh-cn`, v1.148.0) · 7217 of 7309 sites
- 日本語 (`ja`, v1.148.0) · 7217 of 7309 sites
- 한국어 (`ko`, v1.148.0) · 7217 of 7309 sites
- Deutsch (`de`, v1.148.0) · 7217 of 7309 sites
- français (`fr`, v1.148.0) · 7217 of 7309 sites
- español (`es`, v1.148.0) · 7217 of 7309 sites
- русский (`ru`, v1.148.0) · 7217 of 7309 sites
- italiano (`it`, v1.148.0) · 7217 of 7309 sites
- português (Brasil) (`pt-br`, v1.148.0) · 7217 of 7309 sites
- Türkçe (`tr`, v1.148.0) · 7217 of 7309 sites
- čeština (`cs`, v1.148.0) · 7217 of 7309 sites
- polski (`pl`, v1.148.0) · 7217 of 7309 sites
- Bahasa Indonesia (`id`, v1.0.0) · 7281 of 7309 sites
- norsk bokmål (`nb`, v1.0.0) · 7283 of 7309 sites
- Tiếng Việt (`vi`, v1.0.0) · 7283 of 7309 sites

</details>
<!-- translation:end -->

## Cost

The estimate uses [OpenRouter token prices](https://openrouter.ai/api/v1/models) for calls logged by Claude Code, Codex and Antigravity. It excludes subscriptions. Some days have incomplete logs, and early figures are rounded.

![Estimated cost of $11,251 across 159,058 calls in 2,349 sessions. Claude Opus 5.5 accounted for about 90%. Cache reads cost $3,973 versus $80,427 at full input prices.](port/assets/cost.svg)

## Download

**[Download the latest release](https://github.com/rokartur/rscode/releases/latest)** · [All releases and Insiders](https://github.com/rokartur/rscode/releases)

> [!WARNING]
> Only download RSCode from [GitHub Releases](https://github.com/rokartur/rscode/releases) or [rscode.app](https://rscode.app). Avoid `rscode.dev` and `rscode.org`. Neither domain is affiliated with this project.

### Install from the terminal

The [interactive installer](site/install.py) detects your operating system and CPU (x64 or ARM64). It requires curl and Python 3.10+.

**macOS and Linux**

```sh
curl -fsSL https://rscode.app/install | python3 -I -
```

On Linux, the installer supports APT on Debian 13+ and Ubuntu 24.04+, DNF on Fedora, and AppImage without Nix.

**Windows PowerShell**

```powershell
curl.exe -fsSL https://rscode.app/install | py -3 -I -
```

The installer shows download progress and checks direct downloads against the SHA-256 digest on GitHub Releases. Set `NO_COLOR=1` to disable terminal colors.

| System | Installation |
| --- | --- |
| macOS | Uses Homebrew when available. Otherwise, verifies the app signature and moves RSCode into Applications. |
| Windows | Checks WinGet for the exact package, then tries Scoop. If neither is available, saves User Setup in Downloads for you to run. |
| Linux | Uses APT on Debian 13+ and Ubuntu 24.04+, DNF on Fedora and Nix on NixOS. On other distributions, choose AppImage, DEB, RPM, Flatpak, Snap or Nix. |

<details>
<summary>Install directly with a package manager</summary>

**macOS · [Homebrew](https://formulae.brew.sh/cask/rscode)**

```sh
brew install --cask rscode
```

**Windows · [Scoop](https://scoop.sh/)**

```powershell
scoop bucket add extras
scoop install extras/rscode
```

**Linux · Run with [Nix](flake.nix)**

```sh
nix run github:rokartur/rscode
```

</details>

<details>
<summary><b>Linux</b> · Manual installation and other packages</summary>

Download the package for your architecture. In the download directory, run the matching command with your filename in place of the x64 example. Both installers resolve dependencies and add `rscode` to your PATH.

**Debian 13 / Ubuntu 24.04 or newer**

```sh
sudo apt install ./RSCode-1.151.0.1-linux-x64.deb
```

**Fedora**

```sh
sudo dnf install ./RSCode-1.151.0.1-linux-x64.rpm
```

For AppImage and `.tar.gz`, install WebKitGTK 4.1, GTK 3 and OpenSSL 3 first.

```sh
# Debian / Ubuntu
sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0t64 libssl3t64
```

```sh
# Fedora
sudo dnf install webkit2gtk4.1 gtk3 'libssl.so.3()(64bit)'
```

Linux webviews require X11. The preview has no built-in updater. See [Flatpak and Snap installation](docs/packaging.md#flatpak-and-snap-previews) or use `packages.<system>.default` from the [flake](flake.nix) with NixOS or Home Manager.

</details>

<details>
<summary><b>Windows and macOS</b> · Updates and signature checks</summary>

The macOS app and Windows User Setup update automatically. User Setup also adds `rscode` to your PATH. The portable Windows ZIP links to the latest download.

The Windows release workflow signs the installer and `rscode.exe` in both packages. Earlier builds are unsigned. SmartScreen may warn about a new release. [Verify a Windows download](SECURITY.md#verify-a-windows-download).

</details>

## Build

RSCode implements the VS Code 1.151.0 workbench, editor and services in Rust with [GPUI](https://www.gpui.rs). Extensions run unchanged in VS Code’s extension host on Bun. The default gallery is Open VSX, and you can add other galleries as stores.

This repository contains the port. The build reads the original VS Code source from a separate checkout.

Rust (stable) with [cargo-gc](https://cargo-gc.leostera.dev) 0.2.0, [Bun](https://bun.sh) 1.4.5, Node.js 24 and [Zig](https://ziglang.org) 0.17 (it builds the terminal's libghostty-vt):

```sh
git clone --branch 1.151.0 --depth 1 https://github.com/microsoft/vscode upstream
(cd upstream && npx -y pnpm@12.26.0 install && npx -y pnpm@12.26.0 run compile)
cargo install cargo-gc --version 0.2.0 --locked
bun port/tools/build/build-exthost
(cd native && cargo gc build --release -p app)
native/target/release/rscode
```

[CI](.github/workflows/ci.yml) runs the ledger, README coverage and license checks, and `cargo test --workspace` on macOS arm64 and Linux x64 and arm64, on every push to main and pull request. Windows runs by hand in [windows.yml](.github/workflows/windows.yml) while it is paused.

`port/tools/macos/package-app` (macOS) and `port/tools/linux/package-linux` make the release app. How the work is tracked and checked: [CONTRIBUTING.md](CONTRIBUTING.md). Security issues: [SECURITY.md](SECURITY.md). Community rules: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

## License

[Apache-2.0](LICENSE.txt): the port by Artur Rok, derived from VS Code by Microsoft, whose MIT notice [NOTICE.txt](NOTICE.txt) keeps. Third-party notices: VS Code's `ThirdPartyNotices.txt` in `upstream/`, which the packaged app ships with the licenses of the packages it adds.

<sub>Not affiliated with Microsoft. Visual Studio Code is a trademark of Microsoft.</sub>

<a href="https://www.star-history.com/?repos=rokartur%2Frscode&amp;type=date&amp;legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=rokartur/rscode&amp;type=date&amp;legend=top-left&amp;theme=dark">
    <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=rokartur/rscode&amp;type=date&amp;legend=top-left">
  </picture>
</a>
