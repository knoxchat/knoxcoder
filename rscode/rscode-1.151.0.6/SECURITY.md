# Security policy

## Verify a Windows download

Get the installer or ZIP from [GitHub Releases](https://github.com/rokartur/rscode/releases). Before running or extracting it, find the SHA-256 digest for that exact filename in the release assets. In PowerShell, replace the example filename with yours and compare all 64 characters. Delete the file if they differ. A signature on `rscode.exe` cannot cover extra files added to a ZIP.

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath .\RSCodeUserSetup-x64-1.150.0.1.exe
```

For releases announced as signed, also check the installer and the extracted `rscode.exe` under **Properties > Digital Signatures > Details**. Windows must report a valid signature. If the release notes list a certificate thumbprint, compare it with the one under **View Certificate > Details**. Do not run the file if a check fails.

## Supported versions

Only the latest release and the current pre-release get security fixes. Update before you report: the app updates itself on macOS, and the newest builds are on the [releases page](https://github.com/rokartur/rscode/releases).

## Report a vulnerability

Report it privately through GitHub: [Report a vulnerability](https://github.com/rokartur/rscode/security/advisories/new). Do not open a public issue, pull request or discussion about it.

Include:

- the RSCode version (Help > About) and the operating system;
- what an attacker can do, and what they need first (a file or folder the user opens, an extension, a network position);
- the steps to reproduce it, with a minimal file, folder or extension if one is needed;
- the logs or crash report, if there is one.

You get an answer in the advisory. A fix is published with the advisory after a release contains it.

## Scope

In scope: the port's code in `native/` and `port/`, its patches to VS Code in `port/patches/`, the packaged app and its update feed, and problems in the extension host that the port's changes cause.

Out of scope: vulnerabilities in VS Code itself, which also affect VS Code 1.151.0. Report those to Microsoft: [VS Code security policy](https://github.com/microsoft/vscode/security/policy). Vulnerabilities in a third-party extension go to its author.
