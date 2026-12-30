---
role: review
---

# Security

Read only. Trace the changed input from its origin to the operation that requires authority. Use the relevant [area documents](../../docs/README.md) and [project security policy](../../SECURITY.md). Use synthetic data and local evidence. Keep credentials, private paths and sensitive findings out of public artifacts.

| When the change touches | Check |
|---|---|
| Workspace content, extension calls, terminal or webview messages | Who supplied the input, which window or session owns it, trust and permission checks before side effects |
| Files, archives, URIs or stores | Allowed roots, link handling, source identity and failure behavior |
| Updates, packaging, dependencies or CI | Origin and verification before installation or execution, secret exposure in logs and artifacts |
| FFI, raw pointers or thread transfer | [Memory safety](../../docs/memory-safety.md), lifetime, cancellation, ownership and inventory |
| Storage, network or diagnostics | Data scope, user intent and redaction |

Before edits return required protections with one permitted and one denied case per changed boundary. On review trace both cases through the actual diff. For each finding give the affected symbol, precondition, consequence, evidence, minimal correction and regression check. Separate demonstrated defects from missing evidence. Report which boundaries you could not assess.
