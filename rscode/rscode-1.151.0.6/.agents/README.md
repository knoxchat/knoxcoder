# Running an RSCode Team

Describe the task in the current thread or invoke [`$rscode-team`](skills/rscode-team/SKILL.md) directly. The lead acts as [director](profiles/director.md) automatically, choosing the roles needed and coordinating their work. All five roles report directly to the director, who resolves disagreements, requests fixes and returns one result. [AGENTS.md](../AGENTS.md#orchestration) says which tasks stay in the thread unless you explicitly request the team.

| Try this in the thread | Expected result |
|---|---|
| `$rscode-team is:issue is:open label:bug label:area:terminal` | Read-only plan for the matching issues |
| `$rscode-team Zrealizuj wszystkie issues z tego filtra. Osobne PR-y, dopilnuj CI, bez scalania.` followed by an issue search URL | [Batch](workflows/batch.md) with a fixed issue list, dependencies, independent checks and PR status by commit |
| `$rscode-team Zrecenzuj ten diff niezależnie przez GPT i Gemini, bez zapisu.` | Two independent assessments of one version, with disagreements checked against the source |
| `$rscode-team Zaplanuj zawijanie i przewijanie pola commita w SCM, bez zapisu` | [Plan](workflows/plan.md) with dependencies, file owners and checks. Both changes may need the same writer. |
| `$rscode-team Napraw zawijanie pola commita w SCM` | [Implementation](workflows/implement.md) with a failing case, a fix and independent checks. |
| `Sprawdź bieżący diff, tylko architekt i security, bez zapisu` | [Review](workflows/review.md) of one revision with separate findings and no edits. |
| `Zleć testerom deweloperów sprawdzenie testów z ostatniego commita` | Evidence that the tests detect the defect, or a specific missing case. |
| `$rscode-team Przeprowadź audyt M32, tylko terminal i SCM` | Coverage by unit and unverified surfaces within the requested subset. |
| `Kontynuuj pracę nad SCM` | [Resume](workflows/resume.md) at the first unfinished dependency after checking the current tree. |

## Who Does What

| Role | Responsibility |
|---|---|
| [Director](profiles/director.md) | Scope, assignments, shared files, integration and the final decision on each requirement |
| [Architect](profiles/architect.md) | Trace upstream behavior, separate independent changes and specify contracts between them |
| [Security](profiles/security.md) | Check trust boundaries before implementation and verify the protections afterwards |
| [Developers](profiles/developer.md) | Implement one bounded change with regression tests per assignment |
| [Developer testers](profiles/developer-tester.md) | Independently challenge each developer's patch and the strength of its tests |
| [QA testers](profiles/tester.md) | Exercise the combined result through user actions, platforms and the reference |

Use `bez agentów` to keep the steps local, `bez zapisu` for inspection only, or name just the roles you want. Delegation can consume provider quota. Each worker can see the assigned checkout. A read-only brief is an instruction, not a filesystem sandbox.

## Model Fallback

The [director](profiles/director.md#model-fallback) can replace an unavailable worker automatically when the runner allows it. The default order is another model in the same family, then the other family among GPT and Gemini. Use `bez fallbacku` to disable replacements or specify the order in the request, for example `$rscode-team Zrecenzuj diff przez Gemini 4 Neon, w razie limitu użyj GPT-6.3 Astra. Bez zapisu.`

Profiles inherit the thread's model. To choose another for a run, name the role and model in the request. For a reusable default, set the profile's YAML `model`, `providerInstanceId` and optional `options` to values supported by your runner. Keep credentials and machine-specific settings out of Git.

To set an ordered fallback list for a role, add `fallbacks` to its YAML header. Each entry describes one target. The director checks availability at dispatch. For example, a QA profile can prefer Gemini and allow a GPT replacement.

```yaml
role: test
providerInstanceId: antigravity
model: gemini-4-neon
fallbacks:
  - providerInstanceId: antigravity
    model: gemini-4-carbon
  - providerInstanceId: codex
    model: gpt-6.3-astra
```

## Check a Change

Run `bun test port/tools/ci/docs-check.test.ts` and `bun port/tools/ci/docs-check.ts` following [the testing instructions](../docs/testing.md). Try these scenarios without publishing anything.

| Scenario | Expected decision |
|---|---|
| SCM plan above, then repeat with `bez agentów` | One writer for shared code, two checks, no edits. No children on the second run. |
| Request for issues with a PR filter | Resolve the mismatch before assigning changes. |
| A and B share code, C has a PR, D is blocked by A, E is independent | Start A and E if capacity allows. Recheck B after A releases the file. Report C's PR. Keep D blocked while A is open, even with green CI. |
| Resume after a pending file changed at the same commit | Repeat the affected checks. |
| Gemini quota exhausted during a GPT and Gemini review | Try an eligible distinct Gemini model. Report incomplete coverage if none remains. |
| A developer stops responding after editing files | Confirm termination and recover the partial work before assigning a replacement. |
| Provider unavailable with `bez fallbacku` | Report the blocked role without starting a substitute. |
