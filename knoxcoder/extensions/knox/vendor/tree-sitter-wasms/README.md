<!-- Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License. -->

# Vendored tree-sitter wasm

`web-tree-sitter` 0.26+ only loads language WASMs with a `dylink.0` section.
Most shipped grammars copy that file from their npm package. These four do not
publish one, so `ensureTreeSitterWasms` used to rebuild them with
`tree-sitter-cli@0.27.2`.

That CLI's `install.js` downloads a GitHub release binary. On Ubuntu 22.04
(glibc 2.35, the Linux desktop CI image) that binary does not run
(`GLIBC_2.39` not found), and the download itself often fails with Fastly HTTP
618. The files here are the rebuilt `dylink.0` wasm, so packaging does not
need the CLI.

Regenerate on macOS or Ubuntu 24.04+:

```bash
node --experimental-strip-types scripts/treeSitterGrammars.mts elisp elm ql systemrdl
cp .cache/tree-sitter-wasms/tree-sitter-{elisp,elm,ql,systemrdl}.wasm vendor/tree-sitter-wasms/
```
