# Domain Docs

How the engineering skills should consume this repo's domain documentation when exploring the codebase. Layout: single-context.

## Before exploring, read these

- **`GLOSSARY.md`** at the repo root.
- **`port/notes.md`**: the port's decisions, traps and findings per milestone; it takes the role of ADRs. List its sections with `rg -n '^## ' port/notes.md` and read the ones for the area you work in.
- **`port/ledger.md`**: open decisions and milestones (Work table; the closed rows in `port/ledger/done.md`); one row per upstream unit in `port/ledger/units` (Units table). Search them with `rg`, never read them whole.
- **`ARCHITECTURE.md`** and the area documents listed in `docs/README.md`.

If `GLOSSARY.md` does not exist, **proceed silently**. Don't flag its absence; don't suggest creating it upfront. The `/domain-modeling` skill creates it lazily when terms actually get resolved.

## Use the glossary's vocabulary

When your output names a domain concept (in an issue title, a refactor proposal, a hypothesis, a test name), use the term as defined in `GLOSSARY.md`. Don't drift to synonyms the glossary explicitly avoids. Upstream VS Code names (services, contributions, units) are the default vocabulary.

If the concept you need isn't in the glossary yet, that's a signal: either you're inventing language the project doesn't use (reconsider) or there's a real gap (note it for `/domain-modeling`).

## Flag decision conflicts

If your output contradicts a decision in `port/notes.md` or the ledger's Work table, surface it explicitly rather than silently overriding:

> _Contradicts the decision in port/notes.md "<section>", but worth reopening because..._
