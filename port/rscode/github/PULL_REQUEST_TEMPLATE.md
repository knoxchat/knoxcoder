## Linked issue

Fixes #

Related #

## Summary

## Scope

- Area (`area:*`):
- Layer (`layer:native`, `layer:port`, `layer:infra`):
- Platforms (`platform:linux`, `platform:macos`, `platform:windows`, or all):

## Verification

Commands that were run, and what they showed. For a UI or platform change that CI does not run, name the captures.

## Checklist

- [ ] The linked issue uses `Fixes #` when this closes it, and `Related #` when it does not.
- [ ] Scope names the `area:*` and `layer:*` labels that match the paths changed.
- [ ] Verification lists every automated command that was run.
- [ ] `pr:needs-verification`: a maintainer still has to run this on macOS, Linux, or Windows and post captures. Leave unchecked when the commands above cover it.
- [ ] `risk:high`: this touches `unsafe`, the extension-host protocol, updates, signing, or a hot path (`docs/performance.md`). Leave unchecked otherwise.
