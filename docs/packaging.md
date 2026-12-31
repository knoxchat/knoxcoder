# Packaging, signing and the update feed

How a build becomes the app a user downloads, and how an installed app replaces itself with a newer one. This file goes one level under [ARCHITECTURE.md](../ARCHITECTURE.md), section "Build, packaging, release". The code is `port/tools/macos/package-app`, `port/tools/linux/package-linux`, `port/tools/package/app-files.ts` and `app/src/update.rs` with `app/src/update/install.rs`. Upstream is `build/gulpfile.vscode.ts` for the package and `src/vs/platform/update` for the service; the part Electron leaves to Squirrel.Mac is ported too. How RSCode came to its feed, versions and signing is in `port/notes.md`, section "Milestone 19: product shell, privacy, accessibility, release". KnoxCoder's own names, versions and feed are here, and where the two differ this file holds.

## Names and versions

KnoxCoder 2.x is the Electron app in `knoxcoder/`. A package of this app has 2.x's names, ids and folders, so it replaces an installed 2.x. `port/product.json` has the names the app itself needs; `port/tools/package/identity.ts` has the rest, and `port/tools/package/identity.test.ts` compares both with 2.x's `product.json`. Do not change one of them: the installed app of every user would stay beside the new one.

| Package | Name | Installs to |
|---|---|---|
| Linux archive | `KnoxCoder-<version>-linux-<arch>.tar.gz` | Where the user unpacks it |
| AppImage | `KnoxCoder-<version>-linux-<arch>.AppImage`, with its `.zsync` | One file |
| Debian | `KnoxCoder-<version>-linux-<arch>.deb`, package `knoxcoder` | `/usr/share/knoxcoder`, command `/usr/bin/knoxcoder` |
| RPM | `KnoxCoder-<version>-linux-<arch>.rpm`, package `knoxcoder` | The same |
| Arch Linux | `KnoxCoder-<version>-linux-<arch>.pacman`, package `knoxcoder` | The same (2.x had no such package) |
| macOS | `KnoxCoder-<version>-darwin-<arch>.zip` for updates and `.dmg`, bundle id `com.knox.knoxcoder` | `/Applications/KnoxCoder.app` |
| Windows user setup | `KnoxCoder-<version>-win32-<arch>-user-setup.exe` | `%LOCALAPPDATA%\Programs\KnoxCoder` |
| Windows system setup | `KnoxCoder-<version>-win32-<arch>-system-setup.exe` | `%ProgramFiles%\KnoxCoder` |
| Windows archive | `KnoxCoder-<version>-win32-<arch>.zip` | Where the user unpacks it |

The version is `knoxcoderVersion` of `port/product.json`, three numbers, with `-insider` for a pre-release (`port/tools/package/app-files.ts::displayVersion`). Every package, tag and feed uses it. `version` in `product.json` stays VS Code's, which extensions compare with `engines.vscode`; `release` counts RSCode's releases and is in no name.

## What lives where

| File | Job |
|---|---|
| `port/tools/package/identity.ts` | 2.x's names and ids that `port/product.json` leaves out, and the texts that packages show. |
| `port/tools/package/app-files.ts` | The app folder, the same on every OS: `buildProduct`, `copyAppFiles`, `rebuildNativeModule`, `displayVersion`, `writeFeedEntries`. |
| `port/tools/package/shipped-files.ts` | Which built-in extensions and packages ship. `port/tools/privacy/telemetry-source-check` reads the same list, so the check covers what ships. |
| `port/tools/macos/package-app` | macOS: the bundle around the app folder, Info.plist, the icon, signing, notarization, the update zip, the feed entries. |
| `port/tools/windows/package-windows`, `port/tools/windows/user-setup`, `port/tools/windows/code.iss` | Windows: the app folder and its `.zip`, then the user and the system setup (Inno Setup), the feed entries. |
| `port/tools/linux/package-linux` | Linux: the archive folder, the `.tar.gz`, the AppImage and its `.zsync` (`port/tools/linux/appimage`), the `.deb` (`port/tools/linux/deb`), the `.rpm` (`port/tools/linux/rpm`), the `.pacman` (`port/tools/linux/pacman`), the feed entries. |
| `app/src/update.rs` | The update service: states, schedule, the feed check, the download. |
| `app/src/update/install.rs` | What Squirrel.Mac does upstream: the writable check, verification, the helper that swaps the bundle. |
| `app/src/update/unattended_restart.rs` | The scheduler that restarts to apply an update while the screen is locked (`unattendedRestartScheduler.ts`). |
| `app/src/workbench/update.rs`, `app/src/workbench/update_title_bar.rs`, `app/src/workbench/release_notes.rs` | The commands, menu items, title bar entry and release notes over the service. |

## What a package contains

A package is two layers. The inner one is the app folder, which `port/tools/package/app-files.ts::copyAppFiles` fills the same way for every OS. The outer one is per OS.

| Part | Comes from |
|---|---|
| The `knoxcoder` binary (`KnoxCoder.exe` on Windows) | `cargo gc build --release -p app`, from `native/target/release` or the target triple's folder for another arch. The release profile (`native/Cargo.toml`) uses fat LTO in one codegen unit, for size: 70.3 MB on macOS arm64, 90.0 MB without it (`port/notes.md`, "Build speed"). |
| `bun` in `Contents/Resources` | The host's own bun, or for another arch the pinned release that `port/tools/macos/package-app` downloads and checks against a SHA-256 in the script. On macOS it is not put in `Contents/MacOS`: LaunchServices registers every Mach-O there as the bundle's executable, so the extension host gets a second app registration and a second, bouncing Dock icon. `exthost/src/lib.rs::Runtime::executable` finds it there, and still accepts older bundles that keep it beside the binary. |
| `product.json` | `port/tools/package/app-files.ts::buildProduct`: upstream's `product.json`, then `port/tools/package/identity.ts::identity`, then `port/product.json`, then `version`, `quality`, `commit` and `date`. |
| `out-exthost/bootstrap-exthost.js` | `port/tools/build/build-exthost`. |
| `extensions/` | The built extensions folder that `VSCODE_GPUI_EXTENSIONS` names, filtered by `port/tools/package/shipped-files.ts::shippedBuiltins`, with `port/patches/extensions-*.patch` applied to the copy. |
| `node_modules/` | The pnpm entries the host bundle and the shipped extension code load, copied whole with their relative links; each built-in, and each of its direct subfolders with a package.json of its own (`port/tools/package/shipped-files.ts::packageDirs`, the language servers' `server/`), links the ones its code loads from its own `node_modules`. Of `@vscode/tree-sitter-wasm` only the grammars the app loads, `wasm/tree-sitter-<language>.wasm` for each of `port/tools/package/shipped-files.ts::treeSitterLanguages`. |
| `knox/` | Knox's tree-sitter grammars (`port/tools/package/app-files.ts::copyKnoxResources`), from `native/knox/grammars`. `bun port/tools/package/knox-grammars.ts` downloads the ones that are not in the repository. The folder is beside `product.json` in the app folder. |
| Media under `src/vs/` | The upstream files the workbench reads at run time, listed in `copyAppFiles`, the tree-sitter highlights queries under `src/vs/editor/common/languages/highlights` among them. |
| `LICENSE.txt`, `LICENSE.vscode.txt`, `licenses/rscode/` | KnoxCoder's license (GPL-3.0) and Microsoft's from the root of the repository, and RSCode's `LICENSE.txt` and `NOTICE.txt` from `port/rscode`, which its license wants with every copy (`port/tools/package/app-files.ts::copyLicenses`). |
| `ThirdPartyNotices.txt` | Upstream's notices plus the licenses of what the port adds, among them every crate the binary links, read from `cargo metadata` (`port/tools/package/app-files.ts::crateNotices`), and Knox's grammars. |
| `bin/code` (macOS), `bin/knoxcoder` (Linux, and Windows for Git Bash and WSL), `bin/knoxcoder.cmd` (Windows) | Upstream's scripts with the port's names. |
| `resources/win32/*.ico` (Windows) | Upstream's file type icons, at the path that the registry entries of 2.x name. |
| Info.plist, icons | The reference build's Info.plist for the document types, upstream's `resources/darwin` for their icons, `port/AppIcon.icns` for the app's. |

The binary finds the app folder by its position: `app/src/product.rs::BUNDLED_APP` is the path from the bundle, and `app/src/product.rs::is_bundled` tells a package from a checkout run. `exthost/src/lib.rs::Runtime` takes the `bun` beside the executable before one on `PATH`.

The packaged TypeScript extension starts tsrs over stdio. `port/tools/tsrs/package.ts::copyTsrs` checks the platform archive against its pinned SHA-512 even on a cache hit. Keep the executable beside its standard library declarations and ship its license. Its editor features are Microsoft's TypeScript 7 VS Code client: `port/tools/tsrs/package.ts::bundleClient` fetches `packages/vscode-typescript/src` of microsoft/TypeScript at `typescriptCommit` into `native/target/tsrs/typescript` (Git checks the content by the commit hash; a clean checkout of that commit is reused), bundles it with `port/tools/tsrs/client.ts` into `out/tsrs-client.js`, and fails when the bundle imports a package that is not shipped. Packaging therefore needs Git and, the first time, the network. Update together: the tsrs version, all six npm integrity values, `typescriptCommit` (the TypeScript commit that tsrs release is ported from) and `typescriptVersion` in `port/tools/tsrs/tsrs.js`. The original TypeScript SDK remains available for plugins and commands using the tsserver protocol. Set `js/ts.experimental.useTsrs` to false and reload the window to use it throughout. The extension also gets a `dist/extension.js` that loads `out/extension.js`: vue.volar finds the extension by resolving that path (`port/tools/package/app-files.ts::writeDistEntry`, rscode#422).

**Invariant:** a new file the app reads at run time is added to `copyAppFiles`. A checkout normally reads it from `upstream/`. On Windows, `app/src/webview.rs::pre_dir` reads the webview host page from `out-exthost/build`, where `port/tools/build/build-exthost` applies the keyboard paste patch. `port/tools/package/app-files.ts::copyAppFiles` must package that same page on Windows. `port/tools/checks/app-smoke` starts the package from outside the checkout to catch missing files.

**Invariant:** every native binary in a package has the package's arch. `port/tools/macos/package-app` rebuilds a `.node` of another arch with `node-gyp` and then fails on any Mach-O that `lipo -archs` reports as another arch; `port/tools/linux/package-linux` does the same for ELF files. There are no universal builds.

**Trap:** `port/tools/macos/package-app` fails when `out-exthost` is older than `port/tools/build/build-exthost`, `port/product.json` or a `port/patches/src-*.patch`. It compares with the port's inputs only, so after a change in `upstream/` run `port/tools/build/build-exthost` yourself.

## Signing and notarization

All of it is in `port/tools/macos/package-app`, in this order. The order is the contract: each step seals what the earlier ones wrote.

1. Sign every Mach-O in the app folder (native modules, ripgrep), with the hardened runtime and no entitlements.
2. Sign `bun` with the entitlements `allow-jit`, `allow-unsigned-executable-memory` and `disable-library-validation`: JavaScriptCore needs the first two, and bun loads native modules signed by others.
3. Sign the bundle, with the same entitlements.
4. When it is to be notarized: zip, `notarytool submit --wait`, `stapler staple`.
5. `codesign --verify --deep --strict`. Only when it passes: make the update zip and write the feed entries. The zip is made with `ditto --norsrc --noextattr`: without them it holds `._` files, other unzippers write them into the bundle, and the seal breaks ("KnoxCoder is damaged"). The script fails when the zip holds one.
6. With `DMG=1`: the disk image, signed and notarized like the app.
7. `spctl -a`, as the exit code. Where Gatekeeper assessments are disabled it accepts any bundle, so the script reports "not assessed" and exits 3 instead of a pass. An ad-hoc signature is not assessed, because Gatekeeper refuses all of them.

What it needs, by name. No private key and no password is in the repository; `port/notes.md`, "Signing", names the identity and its Team ID:

| Name | What it is |
|---|---|
| `.env.signing` | The file in the root of the repository that 2.x's `build_dmg.sh` reads: `APPLE_SIGNING_IDENTITY`, `NOTARIZE`, `BUNDLE_ID`, and `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` for the notary. `port/tools/macos/signing.ts` reads it when `IDENTITY` is unset. Git ignores it: it is never committed, and only its owner should be able to read it. Over ssh use a keychain profile, because the commands then go through a script. |
| `IDENTITY` | Environment variable: the name of a Developer ID Application identity. Its private key is in the login keychain of the build machine. `-`, or unset without the file, means ad-hoc signing. |
| `NOTARIZE` | Environment variable: `1` notarizes, anything else does not, whatever the file says. |
| `APPLE_NOTARY_KEYCHAIN_PROFILE` | Environment variable: the `notarytool` keychain profile on the build machine, by default `knoxcoder-notary`, stored once with `xcrun notarytool store-credentials`. It holds the Apple ID, the team and an app-specific password. |
| `FOREIGN_IDENTITY` | Environment variable of `port/tools/release/update-check` only: a second signing identity, for the update that must be refused. |

The Mac that signs does not have to build. Start **Build desktop apps (Rust)** for macOS, unpack its artifact `knoxcoder-rust-darwin-arm64-unsigned` and run `APP_ZIP=<folder>/KnoxCoder-<version>-darwin-arm64.zip DMG=1 port/tools/macos/package-app`: it replaces the ad-hoc signatures, notarizes, and writes the update zip, the disk image and the feed entries. `TAG` and `PRERELEASE` have to be those of the build.

The macOS Release workflow in `port/rscode/github/workflows/macos.yml` runs on a version tag or manually on `main` (select `prerelease` for Insiders). Review the commit before approving `macos-signing`. The two builds stage the apps without credentials. A fresh runner uses `port/tools/macos/macos-sign` to import one Developer ID Application identity into a temporary keychain, sign both bundles and submit them to Apple. The `darwin-arm64` and `darwin-x64` artifacts contain the signed update ZIPs and their feeds. The disk image jobs package the signed apps for manual installation and upload `darwin-arm64-dmg` and `darwin-x64-dmg`. Publish both DMGs alongside the ZIPs after the workflow succeeds and include their SHA-256 digests in the release notes.

To provision or rotate the environment, export the Developer ID Application certificate with its private key from Keychain Access as a password-protected PKCS#12 file outside the checkout. Run `port/tools/macos/macos-signing-secrets /path/to/DeveloperID.p12` from an interactive terminal with GitHub CLI access to the repository. It prompts for the export password, Apple Account email and an app-specific password, reads the team from the certificate and replaces the environment secrets `MACOS_CERTIFICATE_P12_BASE64`, `MACOS_CERTIFICATE_PASSWORD`, `APPLE_TEAM_ID`, `APPLE_ID` and `APPLE_APP_SPECIFIC_PASSWORD`. Use the same team as the installed app so existing releases can update.

### Microsoft Store

Reserve KnoxCoder as an MSIX app in Partner Center. From Product identity copy `Package/Identity/Name`, `Package/Identity/Publisher` and `Package/Properties/PublisherDisplayName` into GitHub Actions repository variables `STORE_IDENTITY_NAME`, `STORE_PUBLISHER` and `STORE_PUBLISHER_DISPLAY_NAME`. These fields go into the public manifest. Set the name last to enable packaging on stable releases.

Run Microsoft Store on `main` to package the latest stable release. The workflow verifies the portable archives against the release digests and creates `store-x64` and `store-arm64`. Extract the two MSIX files from the combined `KnoxCoder-Microsoft-Store` artifact and submit both in one Partner Center submission. Microsoft signs them. The editor runs desktop processes for terminals, language servers and extensions, which is why the manifest requests `runFullTrust`. Check the packaged app, terminal, extension host and opening a folder from the command line on Windows before publishing. Manual runs only package the release.

After the first Store publication, optionally enable submission on stable releases. Associate an Entra application with Partner Center and grant it permission to manage submissions for this product. Configure a GitHub Actions federated credential with the repository's `microsoft-store` environment as its subject and audience `api://AzureADTokenExchange`. Restrict this environment to release tags and require a release reviewer. Set its variables `STORE_PRODUCT_ID` (Store ID), `STORE_CLIENT_ID` and `STORE_TENANT_ID`. No client secret is needed.

Set the repository variable `STORE_AUTO_SUBMIT=true` last. Before approving the job, check the tag, workflow and both packages. Approval authorizes immediate publication after certification. The workflow rechecks the latest release, refuses a pending submission and updates both architectures together. If submission fails after creating a draft, inspect its state before retrying. Manage API-created drafts through the [Store submission API](https://learn.microsoft.com/windows/uwp/monetize/manage-app-submissions). Remove the variable to return to manual upload.

### Windows releases

For Windows, pushing a version tag such as `v3.0.0` or `v3.0.0-insider` starts the release build in `port/rscode/github/workflows/windows.yml`. To stage packages before tagging, run Windows on `main` with `release` selected and choose `prerelease` for Insiders. A tag determines the channel and must match the packaged version. Ordinary branch checks stay unsigned. Publishing a GitHub Release remains manual.

Review the commit before approving the `windows-signing` environment. Only the two signing steps read its `CERTUM_EMAIL` and `CERTUM_OTP` secrets. Rotate any exposed TOTP seed with Certum before approving. The `sign` job uses the pinned ssign archive, checks the timestamp and Authenticode trust, and matches the SHA-256 certificate fingerprint in `port/tools/windows/sign.ps1`. The fingerprint is still that of RSCode's certificate, because the workflow of 2.x signs nothing on Windows: the script refuses every other certificate until KnoxCoder's own is entered. Publish only the final `win32-x64` artifact from a successful signing job. The one-day `unsigned-win32-x64` artifact is an intermediate input.

The x64 artifact contains both the current-user and all-users installers, signed as one batch. Verify both signatures before uploading them and omit the all-users row if the signed asset is not published. To update a system installation, download the newer system setup and run it as an administrator; the in-place user updater is unchanged. The ARM64 setups have no signing lane.

After a successful Windows x64 run, GitHub Actions commits the installer to the `windows-installer` branch as `KnoxCoder-win32-x64-user-setup.exe` using Git LFS. The branch gets the signed installer when signing runs and the unsigned installer for ordinary manual runs. The Microsoft Store workflow still requires archives for both architectures, so publishing a stable release to the Store requires a separately built arm64 archive.

**Trap:** the login keychain stays locked in an ssh session, so codesign with a Developer ID fails there with `errSecInternalComponent`. `inGuiSession` in `port/tools/macos/package-app` writes the commands to a `.command` file that Terminal opens in the GUI session and waits for its exit code. A build machine with no user logged in at the screen cannot sign with a Developer ID.

**Trap:** an ad-hoc signed app can be packaged and started, but it can never update: `app/src/update/install.rs::verify_signature` refuses when the installed bundle has no Team ID. A test of the update path needs a Developer ID.

## Update check and apply

There is one `app/src/update.rs::UpdateService` per app, created with the first window by `app/src/update.rs::service`; upstream's lives in the main process. Windows subscribe to its `State` events. The decisions are upstream's (`abstractUpdateService.ts`, `updateService.darwin.ts`); the release channel is a port addition.

The service is `Disabled` unless the app runs from a package and its `product.json` has `updateUrl`, `commit` and `date`. Only the packaging scripts write `commit` and `date`, so a checkout run never checks.

What must pass before the installed app is replaced, in order:

1. The bundle and its parent folder are writable and the app is not translocated (`app/src/update/install.rs::check_writable`), before the feed is read.
2. The feed entry is newer than the running build and has a SHA-256 hash, and its URL is https, or http on a loopback host (`app/src/update.rs::parse_feed`).
3. The downloaded zip has that hash, and holds exactly one `.app` (`app/src/update/install.rs::verify_download`).
4. The bundle's signature is valid and satisfies the installed bundle's designated requirement, with the same identifier and Team ID (`verify_signature`).
5. After the app quit, the helper checks 4 again on the staged bundle, then swaps (`app/src/update/install.rs::apply_update`).

**Invariant:** trust comes from the installed app's own signature, not from the feed. The feed and the hash in it are served from the same place as the zip, so the hash proves only that the download is whole. Step 4 is what stops a foreign build, and it must stay a check against the installed bundle.

**Invariant:** the helper verifies again because the staged bundle waits in a cache folder the user can write, for as long as the app keeps running. Do not pass the result of step 4 to the helper instead.

**Invariant:** a failed update leaves the installed app as it was. `app/src/update/install.rs::replace` moves the installed bundle aside first, and on any failure after that moves it back. A helper started with `--relaunch` starts the app again whether the swap passed or not.

The helper is the app's own executable: `app/src/main.rs` hands `app/src/update/install.rs::APPLY_UPDATE` to `apply_update` before it starts anything else. `spawn_helper` puts it in its own process group so it outlives the app. It starts on app quit, from `Ready` (a plain Quit, no relaunch) and from `Restarting` (Restart to Update). Its log is `ShipIt_stderr.log` in `app/src/update/install.rs::shipit_dir`.

**Trap:** the staging folder is removed at startup and when a check or a download fails. A `Ready` update that was not installed on quit is downloaded again.

**Trap:** the feed's platform is `exthost/src/stores/mod.rs::CURRENT_TARGET_PLATFORM`, fixed at compile time: an x64 build under Rosetta stays on the x64 feed. Linux has no apply path. A found update waits in `AvailableForDownload`, and Download opens `downloadUrl` (the latest release's page) in the browser, else the archive's link (`updateService.linux.ts`). On Windows only the user setup updates in place. No feed names the AppImage, the `.deb`, the `.rpm` or the `.pacman`.

## Update feed

An installed 2.x and this app read the same files from the releases of `updateUrl`. `port/tools/package/app-files.ts::writeFeedEntries` writes them beside each package, and `port/tools/package/feed.test.ts` reads them with 2.x's own code (`src/vs/platform/update/common/githubReleaseUpdate.ts` in the root of the repository).

| File | Release it is uploaded to | Read by |
|---|---|---|
| `latest-<target>.json` | The release itself, which has to be GitHub's latest: the address is `<updateUrl>/latest/download/latest-<target>.json` | 2.x, and this app on the `latest` channel |
| `latest-<target>-prerelease.json` | The release with the fixed tag `pre-release` | This app on the `pre-release` channel |

The targets are `linux-<arch>`, `darwin-<arch>`, and on Windows `win32-<arch>-user`, `win32-<arch>-system` and `win32-<arch>-archive`, each with its own setup or archive. An entry has `url`, `name`, `version` (the commit), `productVersion` (KnoxCoder's version), `sha256hash`, `timestamp`, `notes` and `pub_date`. A stable build writes both files, a pre-release only the second.

**Invariant:** `timestamp` is the build's `date` in `product.json`. The app takes an entry of its own version with a later time for an update. 2.x's `scripts/ci/generate-update-metadata.mjs` writes the time at which it runs, so it is not to be used for these packages.

**Trap:** GitHub has one latest release for the whole repository. Once 3.0.0 is it, a later 2.3.x must not be marked as latest, or every 3.x stops finding its feed. A release that lacks the package of one system leaves the 2.x there without a feed file; it then looks for an asset with 2.x's name and finds none.

## Upgrade from 2.x

The user's data is not touched: settings, extensions and Knox's data are in folders of the user, and no package script opens them.

| System | How 2.x becomes 3 |
|---|---|
| Debian, RPM | Install the new package. It is the same package with a higher version. 2.x's updater only opens the download of the `.tar.gz`, as it did before. |
| Archive, Windows `.zip` | 2.x opens the download. The user unpacks it in place of the old folder. |
| macOS | 2.x downloads the `.zip` and replaces itself (Squirrel.Mac), when both apps are signed by the same team. It does not compare `LSMinimumSystemVersion`: on a macOS before 13 the new app does not start. |
| Windows, user setup | 2.x downloads the setup and starts it in the background; Restart to Update applies it. |
| Windows, system setup | 2.x downloads the setup and starts it when the user restarts to update; Windows asks for an administrator. |

**Trap:** `extensions/node_modules/<package>` are folders in 2.x and links here. dpkg keeps a folder that a package turns into a link, and rpm refuses the package. `port/tools/linux/debian/preinst` uses `dpkg-maintscript-helper dir_to_symlink`, `port/tools/linux/code.spec.template` moves the folder away in `%pretrans`; both get the list from `port/tools/linux/system-files.ts::folderLinks`.

**Trap:** 2.x starts the user setup while it still runs, with `/verysilent /update=<file> /nocloseapplications`, and waits for the mutex `knoxcoder-ready`. `port/tools/windows/code.iss` `WaitForApp` creates it, waits until the app's mutex `knoxcoder` is gone and only then replaces files; a cancel file ends the setup with nothing changed. The updates of this app need the same mutex from the app.

The setup removes Electron's files by name, because the folder can hold files of the user, and refuses a folder with the other kind of setup in it (`PrepareToInstall`). `knoxcoder-tunnel` is not part of this app: a tunnel service of 2.x is removed.

## Flatpak and Snap previews

After `port/tools/linux/package-linux`, run `port/tools/linux/store-packages native/target/KnoxCoder-linux-x64` on x64 or replace `x64` with `arm64` on arm64. Install `snapd` and `flatpak` on the builder. The script stages one private copy, removes `updateUrl` from its product metadata and writes `.snap` and `.flatpak` beside the archive. Insiders uses the Flatpak beta branch and Snap grade devel. The archive keeps its feed.

Only install local files from a trusted build. Neither package has a store listing or automatic updates yet. To upgrade, install the newer file. The Snap has classic access, and the Flatpak can read and write host projects and request host commands.

- Flatpak uses GNOME SDK 50 for WebKitGTK 4.1 and development tools. Install with `flatpak install --user ./KnoxCoder-<version>-linux-x64.flatpak`, then run `flatpak run io.github.knoxchat.knoxcoder`. Run `flatpak-spawn --host bash` in the integrated terminal for the host shell.
- Snap uses the same host libraries as the Linux archive. Install with `sudo snap install --classic --dangerous ./KnoxCoder-<version>-linux-x64.snap`, then run `snap run knoxcoder`. The local file lacks a store signature, which is why snapd requires `--dangerous`.

For store distribution, register the Snap name and obtain classic approval before uploading. Flathub needs its own reviewed manifest with pinned release sources for both architectures and AppStream metadata. The Linux workflow publishes neither package to a store.

## What a release needs

A release is made by hand. `desktop-rust.yml` in `.github/workflows` builds and tests the packages for all systems when it is started by hand or a push changes the packaging, and publishes nothing; RSCode's workflows in `port/rscode/github/workflows` do not run here. What must be true:

- `knoxcoderVersion` in `port/product.json` is raised, and `port/tools/build/build-exthost` ran after that.
- One run of `port/tools/macos/package-app` per arch, with `.env.signing`, or with `IDENTITY` and `NOTARIZE=1`, on a machine with a GUI session. `PRERELEASE=1` makes an Insiders build; `TAG` must be the tag the files are uploaded to, because the feed entry's URL names it.
- A stable release writes both feed entries, a pre-release only the pre-release one (`port/tools/package/app-files.ts::writeFeedEntries`). Both channels read fixed URLs, so an entry uploaded to the wrong release is an update nobody sees.
- The tag picks the channel: a version or tag ending in `-insider` (`v3.0.1-insider`) is published as a GitHub pre-release, one without it (`v3.0.1`) as GitHub's latest release.
- The release notes carry the `port/tools/perf/bench` table of this build against VS Code, Zed, Winc and Wu, with the commit, the date and the machine load; the README links to the latest release's notes for them.
- `port/rscode/github/workflows/linux.yml` builds the Linux packages (`.tar.gz`, AppImage, `.AppImage.zsync`, `.deb`, `.rpm`, `.pacman`, `.flatpak`, `.snap`) as artifacts. The `appimage-x64` and `appimage-arm64` jobs use Ubuntu 22.04 and `LINUX_FORMAT=appimage` for the bundled build. The `linux-x64` and `linux-arm64` jobs keep Ubuntu 24.04 for the other formats. Local builds without `LINUX_FORMAT` still use system libraries. Upload each AppImage and its matching `.zsync` to the same GitHub release without renaming either file: an AppImage updates from GitHub's latest release by that name. Publishing a release starts `port/rscode/github/workflows/update-flake.yml` and `port/rscode/github/workflows/update-issue-release-options.yml`, which commit to the default branch.
- `nix/release.json` names a release with both Linux archives. Until 3.0.0 is published it has placeholder hashes, and `nix build` fails.

### Take a release back

1. Make the GitHub release a draft, or mark the one before it as latest. The stable feed is a file of the latest release, so it is the earlier one again.
2. Upload the earlier `latest-<target>-prerelease.json` files to the release `pre-release` when the bad build wrote them.
3. Keep the tag, and publish a fix with a higher version. The feed never offers a lower version (`app/src/update.rs::parse_feed`), so who has the bad build stays on it until then, or installs the earlier package by hand.

### Release notes

Use RSCode's [1.151.0.3](https://github.com/rokartur/rscode/releases/tag/v1.151.0.3) as the example. Copy [the release template](../port/tools/release/RELEASE_TEMPLATE.md) to a local draft.

1. Choose the previous published release for the channel. Skip unpublished candidates. The first release of this app follows the last 2.x.
2. Lead with the biggest change for someone upgrading. Put changes to signing, security or required upgrade steps above the highlights. Confirm signing and notarization against the actual builds. For Windows distinguish the installer and the executable inside the ZIP, explain how to verify them and link to the verification guide.
3. Group the full changelog by platform and topic. Explain what changed for users. Account for every PR and direct commit in `git log --reverse --oneline <previous>..<current>`, including packaging, documentation and tooling. Group related commits under their PR and link standalone commits directly. Include the comparison link as well as the full text.
4. Match the download table to the uploaded assets, including portable builds. Remove missing packages and empty sections. Copy each download's filename and SHA-256 digest from the release assets into the expandable table. Check the rendered links, hashes and changelog coverage before publishing.

Fill in the prose, the versions of Zed, Winc and Wu, and the test conditions. Enter the ten rows of medians from `port/tools/perf/bench` for the packaged build using the default 90-second measurement window. Keep raw samples in `port/results/project/benchmark.md`. Leave `{{channel}}`, `{{version}}`, `{{upstream}}`, `{{previous}}`, `{{compare}}`, `{{assets}}`, `{{release}}` and `{{chart}}` for `port/tools/release/release-notes.ts` (`render`).

Run the generator from the root of this tree with the new and previous tags in that order, then VS Code's version. Use the actual tags, including any `-insider` suffix. Write the output to a different file from the draft.

```sh
bun port/tools/release/release-notes.ts draft.md v3.0.1 v3.0.0 1.151.0 > notes.md
```

Review the generated Markdown and the versioned SVG (RSCode's [1.151.0.1](../port/results/releases/v1.151.0.1.svg) is an example). Merge `port/results/releases/<tag>.svg` into `main` before publishing so the absolute image URL works on GitHub and in the editor. Keep earlier charts intact. Paste `notes.md` into the release draft or supply it with `--notes-file` when creating the release. GitHub does not apply the template automatically.

## Check a change

- `port/tools/linux/test-appimage <image>` checks the first window without arguments after resizing it on an 800×600 X11 desktop, then runs the editor and webview messaging tests in an offline Ubuntu 22.04 container without WebKitGTK. Run it on the target architecture.
- `port/tools/build/linux-build 'bun test port/tools/linux/appimage.test.ts'` builds small stable and Insiders images with the pinned runtime from GitHub. It reads the embedded update information, extracts the desktop entry without FUSE and checks the zsync filename, URL and checksum.
- `port/tools/checks/cargo-test -p app update::` runs the feed, state and install tests; `a_failed_move_in_puts_the_installed_app_back` is the one for the swap.
- `port/tools/infra/studio 'port/tools/macos/package-app'` makes an ad-hoc signed package. Its exit code is `codesign --verify`'s, and with an `IDENTITY` else `spctl -a`'s: 3 with a good signature on the Studio, where Gatekeeper assessments are disabled, so read the `codesign --verify ok` line.
- `port/tools/infra/studio --lane 'port/tools/checks/app-smoke'` starts that package from outside the checkout.
- `port/tools/release/update-check` is the end to end check: it packages an old build, a new one, a pre-release and a foreign-signed one, serves them with `port/tools/release/update-feed`, and runs each update and each refusal. Its header has the two commands; it needs `IDENTITY` and `FOREIGN_IDENTITY`.
- `DISPOSABLE=1 port/tools/linux/test-upgrade <file.deb or file.rpm>`, as root in a container or on a CI runner, installs a stand-in for 2.3.6, then the package over it, and checks the files, the links and the user's data. In Docker the `.rpm` needs `--cap-add SYS_ADMIN --security-opt seccomp=unconfined`.
- `port/tools/windows/test-upgrade.ps1` does the same on Windows with the real setup of 2.x, through the arguments of its updater; `port/tools/windows/test-setups.ps1` installs and removes both setups side by side; `port/tools/windows/test-update.ps1` updates this app from a local feed. They change the installed programs, so they want `DISPOSABLE=1`.
- `bun test port/tools/package port/tools/windows` after a change to a name, the feed or `port/tools/windows/code.iss`. It does not compile the setup: that needs Inno Setup, on Windows.
- `bun test port/tools/linux/store-packages.test.ts` checks both channels on Linux with snapd, squashfs-tools, flatpak and ostree. In containers without user namespaces, `FLATPAK_UNSANDBOXED_ICON_CHECK=1` runs the icon validator directly for the repository icon.
- `bun test port/tools/linux/pacman.test.ts` after a change to `port/tools/linux/pacman` or `port/tools/linux/system-files.ts` (it checks `.PKGINFO`, layout, permissions and, when `pacman` is installed, `pacman -Qpi` and `pacman -Qpl`).
- `bun test port/tools/linux/rpm.test.ts` after a change to `port/tools/linux/rpm`, `port/tools/linux/system-files.ts` or `port/tools/linux/code.spec.template` (it skips where `rpmbuild` is missing, macOS); then install the package with `dnf install` on a clean Fedora (`port/notes.md` milestone 23, "RPM package").
- `bun test port/tools/linux/deb.test.ts` after a change to `port/tools/linux/deb` or its templates (it skips where `dpkg-deb` is missing, macOS); then install the package on a clean Ubuntu 24.04 and Debian 13 and run `port/tools/linux/smoke` with `APP=/usr/share/knoxcoder/knoxcoder` (`port/notes.md` milestone 23, "Debian package").
- `port/tools/ci/check-licenses` after a new crate: it allows the GPL for the crates in `native/knox` only.
- `port/tools/privacy/telemetry-source-check` after a change to what ships.

## Installer artwork and repository preview

- On the Studio with uv installed, run `port/tools/infra/studio 'DMG=1 port/tools/macos/package-app'` with the usual signing options to add a disk image next to the update zip. The app inside retains its signature and any stapled ticket. The feed continues to point to the zip.
- For a layout check with an existing bundle, run `port/tools/infra/studio 'uvx --from dmgbuild==1.6.7 dmgbuild -s port/tools/macos/dmg.py -D app=native/target/KnoxCoder.app KnoxCoder native/target/KnoxCoder.dmg'`. The background is `port/assets/dmg-background.tiff`, 480 × 320, which is 2.x's; `port/tools/macos/dmg.py` `icon_locations` has the positions that belong to it.
- Windows setup reads `port/assets/windows/inno-big-*.bmp` and `inno-small-*.bmp`, which are 2.x's, through `port/tools/windows/code.iss` `WizardImageFile` and `WizardSmallImageFile`. Check the welcome, license and finish pages in an interactive install.
- Upload `port/assets/social-preview.png` in the repository's Settings → General → Social preview. GitHub stores this separately from the README.
