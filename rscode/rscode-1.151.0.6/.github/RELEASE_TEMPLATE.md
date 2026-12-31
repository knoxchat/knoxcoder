**{{channel}} · KnoxCoder {{version}} · VS Code {{upstream}}**

**{{Most important change for users upgrading, especially a change to signing or security.}}** {{Explain what changed from the previous release, which downloads it affects and any action users must take.}}

{{State the verified Windows signing and macOS notarization status. Explain how to check the installer and the extracted executable and how to verify the ZIP checksum.}} [Verify a Windows download](https://github.com/knoxchat/knoxcoder/blob/v{{version}}/SECURITY.md)

## Highlights

- **{{Feature}}** — {{What you can do now and where to find it.}}
- **{{Fix}}** — {{What used to go wrong and what happens now.}}

## Download

| Package | x64 | ARM64 |
|---|---|---|
| Windows user installer | [x64]({{assets}}/KnoxCoder-{{version}}-win32-x64-user-setup.exe) | [ARM64]({{assets}}/KnoxCoder-{{version}}-win32-arm64-user-setup.exe) |
| Windows all-users installer | [x64]({{assets}}/KnoxCoder-{{version}}-win32-x64-system-setup.exe) | — |
| Windows portable ZIP | [x64]({{assets}}/KnoxCoder-{{version}}-win32-x64.zip) | [ARM64]({{assets}}/KnoxCoder-{{version}}-win32-arm64.zip) |
| macOS DMG | [Intel]({{assets}}/KnoxCoder-{{version}}-darwin-x64.dmg) | [Apple silicon]({{assets}}/KnoxCoder-{{version}}-darwin-arm64.dmg) |
| macOS ZIP | [Intel]({{assets}}/KnoxCoder-{{version}}-darwin-x64.zip) | [Apple silicon]({{assets}}/KnoxCoder-{{version}}-darwin-arm64.zip) |
| Linux AppImage | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.AppImage) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.AppImage) |
| Linux AppImage update metadata | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.AppImage.zsync) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.AppImage.zsync) |
| Linux Debian | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.deb) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.deb) |
| Linux RPM | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.rpm) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.rpm) |
| Arch Linux | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.pacman) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.pacman) |
| Linux Flatpak | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.flatpak) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.flatpak) |
| Linux Snap | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.snap) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.snap) |
| Linux archive | [x64]({{assets}}/KnoxCoder-{{version}}-linux-x64.tar.gz) | [ARM64]({{assets}}/KnoxCoder-{{version}}-linux-arm64.tar.gz) |

{{List platform requirements and known limitations for this build.}} [All release assets]({{release}})

<details>
<summary>SHA-256 checksums</summary>

| File | SHA-256 |
|---|---|
| `{{Exact filename for each download}}` | `{{SHA-256 from the uploaded asset}}` |

</details>

## Full changelog since {{previous}}

[Compare all commits]({{compare}})

### {{Platform}}

- {{Describe each platform change and link its PR or direct commit. Repeat for each affected platform.}}

### {{Feature or area}}

- {{Cover all remaining changes by topic, including fixes and performance work. Link each PR or direct commit.}}

### Installation, documentation and builds

- {{Include packaging, tooling, documentation and release changes with their PR or commit links.}}

## Benchmark

{{chart}}

{{Summarize one improvement and any trade-offs supported by the measurements.}}

<details>
<summary>All measurements and test conditions</summary>

Median of {{runs}} runs after warm-up with `port/tools/perf/bench` on {{machine}}, {{date}}. Build `{{commit}}` opened {{workspace}} with {{cache}} cache. One-minute load {{load}}, memory pressure {{pressure}}.

| Metric | KnoxCoder {{version}} | VS Code {{upstream}} | Zed {{zed}} | Winc {{winc}} | Wu {{wu}} |
|---|---:|---:|---:|---:|---:|
| First window (s) | | | | | |
| Ready (s) | | | | | |
| CPU until ready (s) | | | | | |
| Idle CPU (% of a core) | | | | | |
| Quit (s) | | | | | |
| Peak footprint (MiB) | | | | | |
| Peak RSS (MiB) | | | | | |
| Footprint at 90 s (MiB) | | | | | |
| RSS at 90 s (MiB) | | | | | |
| Extension host footprint (MiB) | | | - | - | - |

</details>
