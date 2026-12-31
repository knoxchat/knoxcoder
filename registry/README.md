# Static registry v1

The envelope contains three strings. `keyId` is lowercase hexadecimal SHA-256 of the independently pinned 32 raw Ed25519 public key bytes. Decode `payload` as standard padded base64. Verify `signature` (standard padded base64, 64 bytes decoded) with Ed25519 over those exact UTF-8 bytes before parsing JSON. Do not reserialize. Sign each entire VSIX file independently with the same algorithm and key. Its `sha256` is lowercase hex. The example uses a disposable key. Never trust it in production.

Use a unique registryId per source. Increase revision for each change including refreshes and withdrawals. Times are UTC. A release is unique by lowercase publisher.name, SemVer and targetPlatform. V1 publishers emit universal VSIX packages. A missing runtime means declarative content. JavaScript uses main. WebAssembly uses rscodeWasm with main, apiVersion 1.0.0 and capabilities ["commands"]. Keep engines.vscode for VSIX tools. engines.rscode specifies a minimum four-part numeric version. Compare components numerically in order. Insider builds use the same numeric minimum as stable builds. The release channel separately controls preview selection. Dependencies and extensionPack contain full IDs. Optional readme and changelog contain inline Markdown. An optional icon on an extension entry is an HTTPS URL. Use release-level Markdown when documentation varies by version. Entry-level readme and changelog are fallbacks.

## Build and host a test store

Run these commands from the repository root with uv. The private seed lives only in the subshell. Save the printed public key separately. Replace the example base with your HTTPS origin and path. For a second independent store use another ID, base, output directory and key.

```sh
(
  set -eu
  tool=port/tools/extensions/registry.py
  mkdir -p registry/out
  export REGISTRY_SIGNING_KEY="$(openssl rand -hex 32)"
  uv run --with cryptography==46.0.5 python -c 'import os; from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as Key; print(Key.from_private_bytes(bytes.fromhex(os.environ["REGISTRY_SIGNING_KEY"])).public_key().public_bytes_raw().hex())'
  uv run --locked --script "$tool" pack extensions/rscode-theme registry/out/v1.vsix
  uv run --locked --script "$tool" sign registry/out/public example https://example.org/registry 1 registry/out/v1.vsix
  cp -R extensions/rscode-theme registry/out/next
  python3 -c 'from pathlib import Path; p=Path("registry/out/next/package.json"); p.write_text(p.read_text().replace("1.0.0", "2.0.0"))'
  uv run --locked --script "$tool" pack registry/out/next registry/out/v2.vsix
  cp -R registry/out/public registry/out/updated
  uv run --locked --script "$tool" sign registry/out/updated example https://example.org/registry 2 registry/out/v2.vsix
)
```

Serve the contents of public at the chosen base. In **Extensions: Manage Stores...** choose **Add Store...** with Alt+Enter (Option+Return on macOS), then enter the full index.json URL and the independently supplied public key. Search for `@store:example`, install **RSCode Themes**, choose **RSCode Graphite** and restart. Upload the new packages from updated before replacing index.json atomically. Check for updates and confirm 2.0.0. Mirrors that change the package URLs need their own signed index and a separate identity.

The checked-in example.json holds a public key and a signed test vector. Serve only the envelope as index.json. Rebuild the package from the embedded files to verify the package signature. The example uses a reserved domain and expires. Generate fresh data for installation.

## Submit or remove an extension

Open a pull request under extensions/&lt;name&gt; with your publisher, ownership evidence, a unique name, license, README, compatibility minimum, source and locked build inputs. Include a reproducible build, test steps, requested permissions and any network or data use. Supply the reviewed runtime files only to pack. It includes all regular non-hidden files except node_modules and target. RSCode extensions target RSCode only.

Maintainers check publisher control, dependency provenance, redistribution rights, permissions and behavior, and approve the exact revision. Reserve rscode.* for the project. Updates need the same ownership checks and a new version. Independent registries set their own policy. Request removal through an issue with the ID, version, proof and reason. Report sensitive problems privately using SECURITY.md. A maintainer can pass `--withdraw ID VERSION REASON` instead of packages to sign a higher revision. Withdrawal preserves the record and existing installations.

Keep production signing material in a protected signing environment. Distribute the public key separately from the index. Refresh before the 30-day expiry with a higher revision and no new packages. Back up the current index, packages and revision. If a key is lost or compromised, disable the source immediately, revoke signing access, review the last known good packages and provision a new identity and pin independently. Reinstall after review. Never lower a revision to recover an older release.

## Maintainer checks

See [runtime examples](runtime.md), [distribution rules](distribution.md) and [protected publication](publishing.md). Run the following in a Studio GUI lane after building the release app, host bundle and examples. The journey uses disposable profiles, signed loopback fixtures, two source priorities and real CLI processes. It stages the theme as a checkout built-in before exercising the user-installed packages. On macOS, the GUI lane checks the selected theme after restart and invokes all three commands on Bun and Node, then checks the update, disablement and removal of the commands. Omit `--commands` for the CLI-only check. Add `--failures` to exercise a changed pin, tampering, expiry, corrupt bytes, replay, identity mismatch, incompatible platform, missing dependency and timeout. Each failed CLI update must leave the installation intact and a retry must use the original source. Test-only loopback URLs are signed separately from the HTTPS generator.

```sh
uv run --python 3.12 --with cryptography==46.0.5 python -B port/tools/extensions/registry_journey.py native/target/release/rscode --commands
```
