# Coverage of VS Code

How much of the editor of VS Code 1.151.0 this port covers, without Knox. `port/tools/ledger/readme-coverage.ts` and `port/tools/translation/readme-translation.ts` write the two blocks below; do not edit them by hand. What is left of Knox is in the ledgers of `native/knox/PORTING.md`.

## Coverage

<!-- coverage:start -->
![661 of 687 items done. 419 of the 444 parts of VS Code 1.151.0 the port covers match upstream 1:1.](../port/assets/coverage.svg)

The [ledger](../port/ledger.md) tracks 444 parts and 243 milestone tasks. 1 work item is still open: 1 for Windows. A part matches VS Code 1:1 when upstream tests or a named check against VS Code pass. The count excludes 154 parts left out by design.

<details><summary>25 parts with open gaps · Area and milestone details</summary>

Each part counts once, even when several issues describe its gaps.

- `workbench/contrib/webview` · 9 gaps · [#595](https://github.com/rokartur/rscode/issues/595), [#414](https://github.com/rokartur/rscode/issues/414), [#402](https://github.com/rokartur/rscode/issues/402), [#864](https://github.com/rokartur/rscode/issues/864), [#366](https://github.com/rokartur/rscode/issues/366)
- `extension/typescript-language-features` · 7 gaps · [#422](https://github.com/rokartur/rscode/issues/422)
- `editor/browser` · 5 gaps · [#526](https://github.com/rokartur/rscode/issues/526), [#477](https://github.com/rokartur/rscode/issues/477), [#1297](https://github.com/rokartur/rscode/issues/1297), [#420](https://github.com/rokartur/rscode/issues/420)
- `workbench/parts/titlebar` · 4 gaps · [#282](https://github.com/rokartur/rscode/issues/282), [#564](https://github.com/rokartur/rscode/issues/564)
- `mainthread/MainThreadLanguageModels` · 3 gaps
- `workbench/contrib/terminal` · 3 gaps · [#897](https://github.com/rokartur/rscode/issues/897)
- `mainthread/MainThreadLanguageModelTools` · 2 gaps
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
- Extension API: the calls extensions make into the editor · 57 verified, 4 with gaps, 29 left out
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

Left out on purpose: AI features, Microsoft services, telemetry, remote and tunnels, by decision ([port/notes.md](../port/notes.md)), and upstream's test infrastructure and the Electron process, IPC and DOM layers the native app replaces.

## Translation

<!-- translation:start -->
![RSCode checks the language pack at 7309 of 7866 detected UI sites.](../port/assets/translation.svg)

A command in the palette and the same command in a menu count separately. Of 5669 distinct English messages, 5481 have at least one lookup. A pack entry can keep the English wording.

<details><summary>Language packs and counting method</summary>

The [offline inventory](../port/tools/translation/readme-translation.ts) compares the core UI with VS Code 1.151.0. It skips extension text and parts marked removed or inapplicable. It flags 557 possible missing lookups and excludes 2363 unmatched strings pending review. Run `bun port/tools/translation/readme-translation.ts --inventory` to see each use.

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
