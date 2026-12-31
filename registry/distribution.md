# Extension distribution

Maintainers choose distribution in `port/product.json` under `extensionDistribution`. The first key is the source ID and the second is the lowercase extension ID. A missing entry or omitted mode means `optional`. The shipping map holds one entry, RSCode Themes as a built-in. This example adds no store.

```json
{
  "extensionDistribution": {
    "example": {
      "example.theme": { "mode": "builtin", "folder": "example-theme" },
      "example.tools": { "mode": "recommended" },
      "example.icons": { "mode": "optional" }
    }
  }
}
```

- **Builtin** ships the reviewed, runtime-ready directory under `extensions/` through `port/tools/package/shipped-files.ts` (`ownBuiltins`) and `port/tools/package/app-files.ts` (`copyAppFiles`). Build any JavaScript or WebAssembly output before packaging. The manifest identity must match. Duplicate IDs and destination folders fail packaging. The bundled copy is available offline even if the source is disabled. A checkout run does not stage this directory.
- **Recommended** offers **Show Extension** once per profile and source after startup. Closing the notification dismisses it across restarts. The action opens a search scoped to the reviewed store and ID. Installation requires an explicit **Install**. Installed or globally ignored IDs, disabled stores, replacement endpoints and user-added stores receive no product prompt. The settings `extensions.ignoreRecommendations` and `extensions.showRecommendationsOnlyOnDemand` suppress it.
- **Optional** leaves discovery and installation to the user. No distribution mode adds a store or changes workspace recommendations.

This RSCode addition follows upstream `build/lib/builtInExtensions.ts` (`builtInExtensions`) for product selection and `src/vs/workbench/contrib/extensions/browser/extensionRecommendationNotificationService.ts` (`hasToIgnoreRecommendationNotifications`) for notification preferences. Neither catalog metadata nor a package manifest selects distribution.

Run `bun test port/tools/package/shipped-files.test.ts` and `port/tools/checks/cargo-test -p app extension_recommendations:: product_distribution`. For release acceptance, package a fixture build, start offline with a fresh profile and confirm one bundled copy. Enable the reviewed source and restart. Dismiss its recommendation, restart again and confirm it stays dismissed. Search for the optional ID explicitly and check that neither unbundled extension was installed.

## Offline package check

The package scripts write the merged product before copying built-ins. Test with the same product override on every platform. On a macOS Studio, build the release app and host bundle, then run the following with a disposable output directory. Run the journey in a GUI lane.

```sh
PRODUCT='{"extensionDistribution":{"open-vsx":{"rscode.theme":{"mode":"builtin","folder":"rscode-theme"},"example.example-javascript":{"mode":"recommended"},"example.example-rust":{"mode":"optional"}}}}' OUT="$OUT/RSCode.app" port/tools/macos/package-app
uv run --python 3.12 --with cryptography==46.0.5 python -B port/tools/extensions/registry_journey.py "$OUT/RSCode.app/Contents/MacOS/rscode" --packaged --recommendations
```

This checks the actual bundle with no checkout extension override. The first launch disables stores, selects RSCode Graphite, then restarts with a signed custom store and verifies the selection, a single theme and no user-installed examples. The custom store cannot issue a product recommendation. The recommendation test uses the reviewed Open VSX entry with test IDs. It runs regular development windows with on-disk storage, checks that the disabled store produced no offer, enables it, clears notifications and checks the persisted offer after restart. No example should install automatically.
