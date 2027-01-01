# Security

KnoxStudio takes the security of KnoxCoder seriously.

**Please do not report security vulnerabilities through public GitHub issues.**

Email **security@knoxstudio.ai** (or open a private advisory on
[knoxchat/knoxcoder](https://github.com/knoxchat/knoxcoder/security/advisories/new)).

## Supported versions

| Version | Supported |
|---|---|
| 3.0.x | Yes |
| 2.x | No. 2.3.6 is the last version: update to 3 |
| 1.x | No |

Threat model and network destinations:

- Version 3: [threat model](docs/knox/threat-model.md), [network](docs/knox/network.md), [privacy](docs/knox/privacy.md)
- Version 2.3, no longer supported: [threat model](knoxcoder/extensions/knox/docs/security/threat-model.md), [network](knoxcoder/extensions/knox/docs/network.md), [privacy](knoxcoder/extensions/knox/docs/privacy.md)

This repository includes Visual Studio Code source from Microsoft. Microsoft's
own reporting process for *upstream* VS Code issues remains
[https://aka.ms/SECURITY.md](https://aka.ms/SECURITY.md). Prefer the KnoxStudio
address for anything in `native`, `extensions/builtin/knox`, `knoxcoder/extensions/knox` or
`knoxcoder/src/vs/workbench/contrib/knox`.
