# Extensions: scan, install, stores, signatures

How an extension gets on disk and into a window: the folders, the scan, the stores, the install path from a store query to a running extension, what is verified, and the built-in set. The code is `exthost/src/extension_management.rs`, `exthost/src/stores/`, `exthost/src/sign.rs`, `exthost/src/zip.rs`, `exthost/src/scan.rs` and their callers in `app/src`. The host process, the wire format and how the workbench reads contributions are in [extension-host.md](extension-host.md). Upstream is `src/vs/platform/extensionManagement`; the decisions are in `port/notes.md`, "Milestone 18: extensions, install, update, gallery".

## What is where

| File | Job |
|---|---|
| `exthost/src/scan.rs` | One folder to one `ScannedExtension`: `package.json` with its `%key%` strings replaced. The built-in scan. |
| `exthost/src/extension_management.rs` | The user folder (`UserExtensions`), the disk jobs (`Job`), and the step that applies a job to the running host (`WindowExtensions`). |
| `exthost/src/extension_validator.rs` | `extensionValidator.ts`: `engines.vscode` and the manifest checks. |
| `exthost/src/zip.rs` | The VSIX reader, a port of `base/node/zip.ts`. |
| `exthost/src/stores/mod.rs` | The stores of `extensions.stores` (`Stores`) and the model every store answers in (`GalleryExtension`). |
| `exthost/src/stores/vscode.rs` | `extensionGalleryService.ts` for a vscode store (Open VSX), and the download of `extensionDownloader.ts`. |
| `exthost/src/sign.rs` | The signature check of a downloaded VSIX. |
| `app/src/workbench/extension_management.rs` | The workbench commands: gallery lookup and download off the main thread, then jobs to the host thread; the watcher of `extensions.json`. |
| `app/src/workbench/trusted_publishers.rs` | The publisher trust prompt before a gallery install. |
| `app/src/workbench/manage_stores.rs` | Extensions: Manage Stores..., Add Store... and Filter > Store. |
| `app/src/cli_process.rs` | `--install-extension` and its siblings in the CLI process, without a window or a host. |
| `app/src/workbench/extensions_view.rs`, `app/src/extensions_model.rs` | The Extensions view and its model of one extension. |

## On disk

- Built-in extensions: `<app root>/extensions`, or the folder in `VSCODE_GPUI_EXTENSIONS`, plus the product.json `builtInExtensions` under `<app root>/.build/builtInExtensions` (`app/src/main.rs::scan_system_extensions`). Nothing writes there at run time.
- User extensions: `<user data>/extensions`, or `--extensions-dir`. One folder per extension, named `<publisher>.<name>-<version>` for a VSIX and `exthost/src/stores/mod.rs::extension_key` for a store install (it adds `-<targetPlatform>`).
- `extensions.json` is the list of what a profile has installed. The default profile's file is in the extensions folder; another profile has its own file and shares the folders. The default profile's file also holds the application scoped extensions of every profile (`port/notes.md`, "Application scope").
- `.obsolete` lists the actual extension folder names to delete at the next start, including a gallery target platform suffix. Startup cleanup also recognizes legacy `<id>-<version>` keys and removes matching platform folders that no profile uses. A folder that starts with `.` is an install in progress, one that ends in `.vsctmp` a delete in progress. `exthost/src/extension_management.rs::clean_up` removes the `.vsctmp` folders and the folder each `.obsolete` key names, once per process start, before any window. Nothing removes a `.` folder that a killed install left.
- Store downloads: `<user data>/CachedExtensionVSIXs/<store id>/<key>`, a folder per store, so two stores' packages of one id and version stay apart (`exthost/src/stores/mod.rs::download_location`). A VSIX cached at the folder's root before the per-store folders is never read again, and, like every cached VSIX, never removed.

The layout is upstream's (`extensionsProfileScannerService.ts`, `extensionManagementService.ts` `ExtensionsScanner`), down to the old `location` each entry keeps beside `relativeLocation`.

**Invariant:** a folder in the extensions folder is installed only when a profile's `extensions.json` names it. A scan never lists the folder itself. The one exception is a default profile with no `extensions.json`: `initialize_profile` writes the file from the folders it finds.

**Invariant:** a folder appears and disappears by rename. An install fills a `.<suffix>` folder and renames it into place (`extract`); a delete renames to `.vsctmp` first (`delete_folder`). A scan that runs at the same time never reads a half-written extension. A new write path keeps this.

## The scan

`exthost/src/scan.rs::scan_extension` reads one `package.json`, applies the display language's messages, and adds the fields of an `IExtensionDescription` (`identifier`, `extensionLocation`, `isBuiltin`). Its result is plain data: the workbench and the host get the same `ScannedExtension`.

The set of a window is built in `app/src/main.rs::open_window`: the built-ins scanned once per process, then `exthost/src/extension_management.rs::add_user_extensions` with the profile's `UserExtensions::scan`. A user extension replaces the built-in with its id unless the built-in is newer, as `dedupExtensions` does.

- A user extension goes through `validate_extension_manifest`, and one that fails is left out with a line on stderr. Built-ins are not validated.
- The display language must be resolved before the first scan (`exthost/src/language_packs.rs::set_nls`), because the scan bakes the translated strings into the description. Another display language scans the built-in extensions again (`app/src/workbench/localization.rs::show_in_language`). A language pack that ships with the app is therefore found without the scan (`exthost/src/language_packs.rs::built_in_language_packs`).
- There is no scan cache. Upstream caches the scanned manifests (`extensionsScannerService.ts` `CachedExtensionsScanner`); the port reads every `package.json` at each start, on the main thread, before the first frame. A change that makes the scan do more per extension is a startup change: measure it ([performance.md](performance.md)).

**Trap:** `--builtin-extensions-dir` and `--extensions-download-dir` are parsed (`app/src/argv.rs`) and their values are read by nothing. The built-in folder is set with `VSCODE_GPUI_EXTENSIONS`, as the tools in `port/tools` do.

## From a query to a running extension

1. The Extensions view or a command asks the stores, `exthost/src/stores/mod.rs::Stores` ("Stores" below). Every call blocks on HTTP, so every caller in a window runs it on the background executor; the CLI process calls it directly. `installable_extension` picks the version: the engine, the target platform, release or pre-release.
2. `app/src/workbench/extension_management.rs::install_from_gallery` asks about an untrusted publisher (`check_trusted_publishers`), before any download.
3. Still off the main thread, `Stores::dependencies_and_packs` lists what must come along, and `Stores::download` fetches and verifies each VSIX with the checks of its store. The result is a list of `Job::InstallGallery`, dependencies first.
4. `app/src/workbench/extension_management.rs::run_extension_jobs` sends each job with `app/src/host_sync.rs::run_extensions`. It travels in the same queue as every other message to the host ([extension-host.md](extension-host.md), "Calls the port makes").
5. On the `exthost-session` thread, `exthost/src/extension_management.rs::WindowExtensions::run` does the disk work, then upstream's `_deltaExtensions`: configuration defaults change first, then `exthost/src/session.rs::delta_extensions` tells the host, which activates the extension if one of its events already fired.
6. The reply is the list of running extensions. `set_running_extensions` reads languages, menus, keybindings and themes from it again.

An install from a VSIX file enters at step 3 with `Job::InstallVsix`; uninstall, and the settings import's `Job::InstallFolder`, at step 4. An enablement change is `Job::Delta`: nothing on disk.

**Invariant:** the disk job and the host delta run on the session thread, one job at a time, because that thread knows which extensions started to activate. The network part runs on the background executor. Besides `clean_up` at startup and `initialize_profile` in a scan, the main thread's one write to the extensions folder is Apply Extension to all Profiles (upstream's capitalization) (`toggle_application_scope`, called from `app/src/workbench/extensions_view.rs`), which changes `extensions.json` and starts nothing.

**Invariant:** an extension whose activation started is neither removed nor replaced until the host restarts (`exthost/src/session.rs::applicable_delta`). The files change on disk; `running` keeps the old one. The Extensions view shows Restart Extensions for this case.

The CLI is a second writer. `app/src/cli_process.rs` calls `UserExtensions` directly, in another process. A window sees it through the watcher (`start_extensions_watcher`): 100 ms after the last change of the profile's `extensions.json` it scans again and sends at most one `Job::Delta` (`apply_profile_extensions`). A read of a half-written file makes no delta; the next change brings the rest.

## What is verified, and when

A VSIX and a store response are untrusted input. A VSIX is a zip an attacker can shape; a store response decides file names, URLs and the public key. The checks, in the order an install meets them:

| When | Check | Where |
|---|---|---|
| Lookup | Every asset URL a store answers (VSIX, signature, public key, README, icon) is https, or http on the loopback host for a store whose own URL is; no URL has user info or a `\`. | `exthost/src/stores/vscode.rs::Gallery::get`, `exthost/src/stores/mod.rs::is_store_url` |
| Download | The cache file's name, the extension's key, is one plain file name: not empty, no `/`, `\`, `:`, `..` or control character, no leading `.`, no trailing `.` or space. | `exthost/src/stores/mod.rs::download_location`, `is_folder_name` |
| Download | The bytes are a zip with `extension/package.json`, two attempts. | `exthost/src/stores/vscode.rs::download_vsix` |
| Download | The signature, unless `extensions.verifySignature` is false or the store's `verify` is `none`. Anything but `Success` deletes the file and refuses the install; `NotSigned` passes only for a private extension of a store the product or a policy configured. | `exthost/src/stores/vscode.rs::check_verification`, `exthost/src/stores/mod.rs::Store::signing` |
| Install | The manifest's id and version are the ones the gallery named. | `exthost/src/extension_management.rs::install` |
| Install | `engines.vscode` accepts this version. | the same function |
| Install | The folder name built from the manifest has no `/`, `\`, `..` or leading `.`. | the same function |
| Extract | Each entry stays inside the target; its size and CRC match. Encrypted entries and unknown compression methods are refused. | `exthost/src/zip.rs::open`, `exthost/src/zip.rs::extract`, `exthost/src/zip.rs::read` |
| Scan | `validate_extension_manifest`, at every start. | `exthost/src/extension_management.rs::scan_valid` |

The signature is not upstream's scheme. Upstream checks a PKCS#7 signature chained to Microsoft's certificates with `@vscode/vsce-sign`. Open VSX signs with Ed25519, so `exthost/src/sign.rs::verify` checks that `.signature.sig` signs the VSIX bytes with the version's public key, then that `.signature.manifest` names the size and SHA-256 of the package and of every entry, and answers upstream's `ExtensionSignatureVerificationCode` names.

- The public key's URL comes from the same store response as the VSIX's. The signature proves the file is the one the store signed, and no more: the root of trust is the TLS connection to the store. There is no pinned key and no certificate chain.
- A VSIX from disk has no signature. It gets the install and extract checks only, as upstream.
- Install Anyway, the prompt of Install on a gallery extension that has no signature (`install_unsigned`), runs the same path with verification off (`install_from_gallery_verifying`). It shows only where the store requires a signature (`exthost/src/stores/mod.rs::Stores::requires_signature`).
- A file already in the store's folder of `CachedExtensionVSIXs` under the right key is used instead of a download. With verification on it is verified again; the zip check of `download_vsix` does not run for it. The port never empties that folder.

**Invariant:** a string from a VSIX or from a store is checked before it names a folder or file that an install or a download writes (`install`, `download_location`, `vsix_file_name`, `extract`). New code that joins such a string to a folder makes the same check.

**Invariant:** `zip.rs` takes every length and offset from the archive. Each offset and stored length is checked against the archive's size before it is used, and a forged entry count reserves no more than the archive could hold (`Archive::open`). The uncompressed size is compared after `read` inflates the entry, and nothing caps the inflated bytes. The reader has no `unsafe` code and answers an error, never a panic, for any input.

## Stores

The setting `extensions.stores` (application scope, so a workspace cannot add a store) lists the stores beside the product's, each `{ id, name, type, url, enabled, verify }`. The defaults are Open VSX (`open-vsx`) and Zed Community (`zed-community`). `port/product.json` `extensionStores` holds the same list, and `the_product_stores_are_the_setting_default` keeps the two equal. `exthost/src/stores/mod.rs::Stores::from_settings` builds the stores:

| Question | Answer | Where |
|---|---|---|
| What names a store? | Its `id`: lower-case letters, digits and `-`, unique, not a Windows device name. The id is the store in `metadata.store`, in the cache folder and in every lookup; `name` is only shown, so a rename keeps the store's extensions updating. | `is_store_id`, `Store` |
| How do the user's entries meet the product's? | By id: an entry with a product store's id changes only the fields it names; any other entry adds a store, after the product's. A product store the user does not name follows the product, so a later change of the default still reaches that user. | `merge`, `changed_store` |
| What is left out? | An added entry with no valid id, type, https URL (http only on `localhost`, `127.0.0.1`, `::1`), or an id or URL an earlier store has; each is a warning on the entry in settings.json. A field this build does not know is ignored; a known field with a value it cannot honor turns a product store off rather than install with less. | `added_store`, `unique`, `same_url`, `unsupported_settings.rs::store_problem_markers` |
| What locks the list? | The `ExtensionStores` policy is the whole list; else `extensions.gallery.serviceUrl` (or its `ExtensionGalleryServiceUrl` policy) is one vscode store. Either way Manage Stores says so instead of opening. | `Lock`, `from_configuration` |
| Which store answers a search? | Every enabled store, in parallel; one page per store with its own error, so one store failing leaves the others standing. | `Stores::search`, `search_pages`, `StorePage` |
| Which store has an id? | The enabled stores in list order; each is asked only for the ids no earlier store had, and an answer is kept only for the ids asked. | `Stores::get_extensions`, `installable_extension` |
| Where does an install come from? | Its store's id is in `metadata.store` of `extensions.json` (`source` stays `gallery`), and the description of the installed extension carries it as `store`. | `UserExtensions::install`, `scan_valid` |
| Where does an update come from? | The extension's own store while it is enabled; none when it is disabled or gone; the enabled stores in order for an install that names no store. | `Stores::updates`, `update_query`, `installed_store` |
| Which store does an install ask? | An installed extension's own store, refused while that store is disabled or removed; else the store of the row it was installed from; else the enabled stores in order. The workbench and the CLI ask the same rule. | `Stores::install_store`, `install_from_gallery`, `cli_process.rs::Installer` |
| Is a signature required? | Per store: `verify: "gallery"` (the default) requires one for every public extension, as Open VSX signs; `verify: "none"` checks none. Only a store of the product or a policy is believed about a private extension and a verified publisher domain. | `Store::signing`, `Store::is_managed`, `vscode.rs::Gallery::to_extension` |

The Extensions view searches every enabled store at once (`extensions_view.rs::load_gallery`, `query_stores`) and merges each load's pages in turns, in the list's order; for an empty search or a sort the merged page is then stable-sorted by the sort's key, install count by default (`extensions_view.rs::merge_order`, `extensions_model.rs::merge_store_pages`). Each store pages on its own (`StorePaging`): the pager asks only the stores whose pages do not yet cover the total they reported.

| Surface | Behavior | Where |
|---|---|---|
| Error row | A store that fails gets `<name>: couldn't connect.` with a Retry link that asks that store alone again. | `extensions_list_view.rs`, `retry_store` |
| No store | With no enabled store a search says `No stores are enabled.` with Manage Stores. | `NO_STORES` |
| Row footer | With more than one store, `publisher · Store name`; with one store, upstream's footer. | `extensions_list_view.rs::row_publisher` |
| `@store:` | `@store:"<name>"` or `@store:<id>` narrows a search, the recommendations and an installed query to one enabled store; Filter > Store (shown with more than one enabled store) types it. | `Query::store`, `Workbench::parse_query`, `manage_stores.rs::register_store_searches` |
| Installs | A row's Install button and dropdown pass its store (`extensions.install` with `[id, false, store]`); the manage menu passes the store of its row (`ExtensionsViewlet::menu_store`, cleared when the menu closes); Install Specific Version lists and installs from the row's store. | `install_dropdown`, `install_another_version` |
| Extension page | More Info has `Store` (the name, `(disabled)` after a disabled one, or `removed`). | `extension_editor.rs` |
| Extensions: Manage Stores... | `workbench.extensions.action.manageStores`, also in the view's `...` menu: a multi-select pick of every store, checked when enabled. Use **Move Up** and **Move Down** to change priority. Accept to save the order and checked stores together. Escape discards pending changes. A store the user added has Remove Store, after a dialog when extensions of this profile came from it. | `show_manage_stores`, `set_enabled`, `remove_store` |
| Add Store... | The pick's button: a URL `is_store_url` accepts, probed in the background (`Stores::probe`), a name defaulting to the host, an id from the host, then a confirmation; a store that signs nothing joins with `verify: "none"` and the confirmation says the check is lost. | `add_store_event`, `new_store`, `confirm_store` |
| settings.json | A store turned to `verify: "none"` by hand is announced by a warning notification. | `extension_management.rs::stores_changed` |

Trusted publishers (`extensions.trustedPublishers`) are keyed by `GalleryExtension::publisher_trust_key`: Zed Community uses `github.com/<owner>`, other product and policy stores use upstream's bare publisher, and a store the user added prefixes the store's host (`<host[:port]>/<publisher>`, `Store::publisher_authority`), so a publisher name on one added store is never trusted on another. The trust dialog names that host (`split_trust_key`).

### Store priority

In **Extensions: Manage Stores...**, move the preferred store to the top. For example, move **Zed Community** above **Open VSX** to ask it first when installing by ID. The first enabled store with the requested extension wins. Choosing Install on a particular search result uses that row’s store. Changing the order keeps installed extensions on their original update source.

The default text search takes one result from each store in priority order, then repeats. Explicit sorting and the empty search still rank by their sort key. To set the same priority in settings.json, list every store in the desired order. Product entries can inherit all fields by specifying only their IDs. Omitted product stores precede the entries in the list.

```json
{
  "extensions.stores": [
    { "id": "zed-community" },
    { "id": "open-vsx" }
  ]
}
```

## Zed extensions

Search for `@store:zed-community` in Extensions to browse the public theme catalog or install a theme from the command line with `--install-extension zed.catppuccin`. To turn it off, clear **Zed Community** in **Extensions: Manage Stores...**. The store uses a reviewed subset of [the community index](https://github.com/zed-industries/extensions). Each editor build includes one version per theme extension. Registry policies still replace the default list.

The catalog search runs locally. Opening details can load a README from GitHub. On installation, `exthost/src/stores/zed/catalog.rs::package` fetches the manifest, license and themes from the author's pinned GitHub commit and verifies every SHA-256 digest before packaging. The editor uses no hosted Zed API. This catalog excludes executable code and compiled grammars.

To refresh the snapshot, run `bun port/tools/extensions/zed-catalog.ts` with GitHub CLI access. Append theme IDs to add candidates. Review repository ownership, licenses, versions and file hashes in the diff. Run `port/tools/checks/cargo-test -p exthost public_catalog_live_packages --ignored` with network access to install each package into a temporary profile and check its theme contributions.

### Additional registries

Add a compatible registry through **Extensions: Manage Stores...** → **Add Store...** or in the application setting `extensions.stores`. A Zed registry serves built packages with `extension.toml` at the archive root. The installer accepts up to 512 MiB of unpacked file data. A source repository by itself cannot supply the compiled grammars and extension code.

```json
{
  "extensions.stores": [
    { "id": "my-zed", "name": "My Zed", "type": "zed", "url": "https://extensions.example.org", "verify": "none" }
  ]
}
```

Replace the example URL with a registry you trust and have permission to use. Zed packages are unsigned. Add Store asks before saving the exception. A manual entry must explicitly set `verify` to `none`. Search with `@store:my-zed`, or install by identifier with `--install-extension zed.toml`. Updates follow the saved store id. Disabling the store stops its updates and keeps installed packages.

`exthost/src/stores/zed.rs::ZedStore` queries the registry and downloads a gzip tar archive. `exthost/src/extension_management.rs::UserExtensions::install_gallery` checks the id and version and extracts to a temporary directory. `exthost/src/zed_manifest.rs::scan` converts declarative contributions to the same descriptions consumed by the workbench. Themes, file icons, snippets and language configurations work in Restricted Mode. A Zed tree-sitter grammar fills in when no TextMate grammar is registered and provides document symbols from its outline query. Embedded-language injections are unsupported. AI contributions and context servers are omitted.

The WASM host in `native/crates/zed_extensions` implements Zed extension APIs through 0.8.0. In trusted workspaces `app/src/workbench/zed_code.rs::Workbench::zed_target` supplies the component for a command. The built-in `extensions/builtin/zed-support` uses the VS Code language client and registers debug adapter factories. Trusting a workspace lets these extensions download and launch native programs. The WASM runtime does not sandbox those programs.

For tests install the fixture target with `cd native && rustup target add wasm32-wasip2`. From the repository root run `port/tools/checks/cargo-test -p exthost zed`, `port/tools/checks/cargo-test -p zed_extensions`, `port/tools/checks/cargo-test -p app zed` and `bun test extensions/builtin/zed-support`. After building the extension host run `port/tools/checks/cargo-test -p app --ignored the_bridge`.

## Built-in extensions

The built-ins are upstream's `extensions/` folder, run as they are. `exthost/src/scan.rs::scan_builtin_extensions` takes every child folder with a `package.json`, in name order, except two lists: `REMOVED_BUILTINS` (sign-in to Microsoft, AI, tunnels and VS Code's color themes, which the port does not ship) and `TEST_BUILTINS` (upstream's product leaves them out too). `scan_dev_system_extensions` adds the extensions product.json downloads (js-debug and its companions), which `port/tools/build/fetch-builtin-extensions` puts in place.

- A built-in cannot be uninstalled, and the workbench refuses a gallery install of its id (`install_from_gallery_verifying`). A VSIX or a CLI install of the same id becomes a user extension that shadows it, and uninstalling that copy puts the built-in back (`WindowExtensions::run`, `Job::Uninstall`).
- To drop a built-in from the product, add its folder name to `REMOVED_BUILTINS`. `port/tools/package/shipped-files.ts` reads the two lists from `scan.rs`, so the package follows.
- Which extensions of the scanned set run is a separate question: enablement, workspace trust and proposed API ([extension-host.md](extension-host.md), "Extensions as data").

## Check a change

- `port/tools/checks/cargo-test -p exthost extension_management`: the folder layout, profiles, application scope, `.obsolete`.
- `port/tools/checks/cargo-test -p exthost stores`: the stores of the settings, merge by id, store URLs, trust keys, routing, updates, the per-store download folders; `stores::vscode`: version choice, target platforms, the query, `verification_failures_refuse_the_install`.
- `port/tools/checks/cargo-test -p exthost sign` and `port/tools/checks/cargo-test -p exthost zip`: signatures; `refuses_entries_outside_the_target`, `detects_corruption`.
- `port/tools/checks/cargo-test -p exthost extension_validator`: upstream's table of `extensionValidator.test.ts`.
- `port/tools/checks/cargo-test -p app extension_management`: the workbench path against a local gallery server, the watcher (`extensions_installed_by_another_source_start_and_stop`).
- `port/tools/checks/cargo-test -p app cli_process`: the CLI commands, the stores of its settings and policies.
- `port/tools/checks/cargo-test -p app manage_stores`: the merged search, error rows and Retry, no enabled store, `@store:`, Manage Stores, Remove Store, Add Store, installs from a row's store.
- `port/tools/extensions/extensions-check` (on the Studio, after `port/tools/build/build-exthost`): packs the fixture VSIXs and installs and uninstalls them in a running app; `PORT_GALLERY=1` adds an install from Open VSX.
- `exthost/src/bin/exthost-probe.rs` with `--install-vsix <file> --uninstall <id>`: the same against a host, without a window.

## Signed static stores

The editor also reads signed static indexes, beside the gallery protocol of upstream's `extensionGalleryService.ts`. KnoxCoder runs no such store and brings no tool to build one: RSCode, which added them, does. `exthost/src/stores/static_registry.rs` has the format. A static entry in application settings uses type `static`, the full HTTPS index URL, its registry ID and an independently confirmed Ed25519 `publicKey`. Enterprise policy can supply these settings. A workspace cannot add a store.

With a signed registry enabled, the editor waits two minutes after opening a window before automatic checks that can fetch a signed index. This includes updates to extensions from that registry or a local VSIX, workspace recommendations and missing dependency lookups. Updates tied to Open VSX and Zed Community keep their normal schedule. Search or choose **Check for Extension Updates** to query immediately.

Disable a source through **Extensions: Manage Stores...** or set its `enabled` field to false. Check the URL, public key, clock, signed revision and engine minimum if a query fails. If an update fails, restore service at the original source and retry it. A registry signature authenticates bytes from that source. Review the publisher before allowing code to run. The gallery exceptions for unsigned installation and disabled signature checks do not apply to static downloads.
