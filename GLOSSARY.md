# Glossary

The words the port of the editor gave its own parts and its own way of working. A VS Code word (part, view, contribution, extension host, context key) means what it means upstream and is not repeated here.

## Language

### The port and its measure

**Upstream**:
The VS Code source at the tag the port follows. It is the specification, and the port reads it and never edits it.
_Avoid_: original, VS Code repo, vscode source

**Reference**:
A running VS Code of the **Upstream** version that the port is compared with: its pixels, its sizes, its API behavior.
_Avoid_: original app, baseline, real VS Code

**1:1**:
The rule that a ported feature matches **Upstream** in behavior, look and tests. A difference is either a **Gap** or a **Decision**.
_Avoid_: parity, compatible, close enough

**Uplift**:
The move of the port from one **Upstream** version to a newer one.
_Avoid_: upgrade, bump, rebase

### Tracking the work

**Ledger**:
The one source of truth for the state of the port: the Work table (open rows in `port/ledger.md`, closed ones in `port/ledger/done.md`) and the Units table (`port/ledger/units`).
_Avoid_: tracker, roadmap, backlog

**Notes**:
The decisions, traps and measurements behind the **Ledger**, one section per **Milestone**. They take the place of ADRs.
_Avoid_: changelog, wiki

**Unit**:
One folder or seam of **Upstream**, tracked as one row of the **Ledger**'s Units table.
_Avoid_: module, feature, component

**Milestone**:
A numbered group of **Units** that ships one feature end to end. It is done only when each of its units is **Verified**, removed or not applicable.
_Avoid_: phase, sprint, epic

**Gap**:
A known difference from **Upstream** in a **Unit**, written in the unit's row with a class and a size.
_Avoid_: TODO, bug, missing feature

**Class**:
What kind of **Gap** it is, which says what closes it: 1 is stale, 2 is a platform limit, 3 is a behavior difference, and `scheduling` and `linux` name their own kind. A class 3 gap keeps its **Unit** from being **Verified**.
_Avoid_: priority, severity

**Ported**:
The status of a **Unit** whose behavior is written and that still lists a **Gap**.
_Avoid_: done, finished

**Verified**:
The status of a **Unit** whose **Narrowest check** passes and that has no open class 3 **Gap**.
_Avoid_: done, complete, tested

**Narrowest check**:
The smallest test filter, tool run or fixture that can fail on one **Unit**. It is the evidence of the unit's row.
_Avoid_: full suite, test plan, smoke test

**Decision**:
A choice of the owner, recorded in the **Ledger** or the **Notes**. A deliberate difference from **Upstream** is always one.
_Avoid_: ADR, assumption, default

**Accepted platform difference**:
A class 2 **Gap** that the owner accepted with one line in the **Notes**, because the OS or the framework cannot give what **Upstream** has.
_Avoid_: known issue, won't fix

### The shape of the code

**Model**:
The plain data and functions of one feature, with no knowledge of the window that shows it.
_Avoid_: service, store, controller

**Workbench**:
The single owner of all state of one window. Upstream's services are its fields and methods.
_Avoid_: app state, window controller, root component

**Part view**:
The cached drawing of one workbench part, drawn again only when that part is notified.
_Avoid_: component, widget, panel

**Session**:
The thread that owns the connection of one window to its extension host and answers the calls that need no window.
_Avoid_: host thread, RPC thread, connection

**Host sync**:
The one ordered queue through which the **Workbench** tells the extension host about state and asks it for answers.
_Avoid_: channel, bridge, bus

**Platform glue**:
The code that calls an OS API, in a file named after the OS beside the portable module that uses it. It is the only place for `unsafe` code.
_Avoid_: native code, bindings, shim

**Hot path**:
Code that runs for each frame, each key or each scroll event.
_Avoid_: critical path, performance-sensitive code

### Extensions

**Store**:
A VS Code gallery the Extensions view searches and installs extensions from, listed in `extensions.stores` by a stable id; Open VSX is the product's. An installed extension updates only from its own store.
_Avoid_: marketplace, registry, source

### Checking a change

**Studio**:
The shared Mac Studio used for builds, tests and GUI runs. Local builds and non-GUI tests work without Studio access.
_Avoid_: CI, server, remote

**Lane**:
A desktop on the **Studio** that one GUI tool holds while it runs, because an app that opens a window takes the focus.
_Avoid_: slot, queue, runner

**Pixel check**:
A comparison of one still window of the port with the same window of the **Reference**.
_Avoid_: screenshot test, visual regression test

**Paired run**:
One step file driven through the port and the **Reference**, for a state that only input reaches.
_Avoid_: e2e test, UI test

**Gate**:
A check with a fixed limit that fails on a performance regression.
_Avoid_: benchmark (a measurement without a limit), perf test

**Budget**:
The measured value of a whole-app metric that a **Gate** holds the port to.
_Avoid_: target, goal, threshold
