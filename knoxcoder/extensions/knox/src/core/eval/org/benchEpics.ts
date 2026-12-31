/**
 * The ten Department bench epics (ORG-120). Each is small enough to read
 * in one sitting and exercises a different path through the org:
 *
 *  1. feature              L1  one ticket, clean
 *  2. bug with repro       L1  seeded bug, caught by review
 *  3. refactor             L2  two tickets in dependency order, PM acceptance
 *  4. dependency bump      L3  RFC + CEO approval + Security (license evidence)
 *  5. flaky test           L1  seeded "retry to hide it" fix, caught by QA
 *  6. security-sensitive   L3  RFC + CEO approval, seeded timing leak caught by Security
 *  7. docs                 L1  a docs ticket with no product code
 *  8. Rust borrow fix      L1  rust preset (rust-reviewer as TL)
 *  9. kernel Kconfig       L3  systems preset (Kconfig is a risky path → RFC + Security)
 * 10. conflicting parallel L1  two lanes at once and a user edit → conflict → bounce → redo
 *
 * "Green" is each epic's test suite as a predicate over the tree; seeded
 * bugs pass it on purpose, so only review, QA, or Security can catch them.
 */

import type { BenchCall, BenchEpicSpec, SeatView } from "./bench";
import { create, edit } from "./bench";

const has = (v: SeatView, file: string, needle: string) => (v.files.get(file) ?? "").includes(needle);

const CLI = `export function parseArgs(argv: string[]): { help: boolean } {
  return { help: argv.includes("--help") };
}
export const HELP = "usage: tool [--help]";
`;
const CLI_TEST = `import { parseArgs } from "../src/cli";
test("--help", () => expect(parseArgs(["--help"]).help).toBe(true));
`;

const feature: BenchEpicSpec = {
  id: "feature",
  label: "feature",
  message: "Add a --verbose CLI flag with a test.",
  files: { "package.json": '{"scripts":{"test":"vitest"}}\n', "src/cli.ts": CLI, "test/cli.test.ts": CLI_TEST },
  tickets: [
    {
      title: "Add --verbose flag",
      type: "feature",
      description: "parseArgs gains a verbose boolean.",
      acceptance: ["parseArgs returns verbose: true for --verbose", "HELP mentions --verbose"],
      scope: ["src/cli.ts", "test/cli.test.ts"],
      deps: [],
    },
  ],
  engineer: (v) =>
    has(v, "src/cli.ts", "verbose")
      ? []
      : [
          {
            name: "builtin_edit_file",
            args: {
              filepath: "src/cli.ts",
              edits: [
                { old_string: "{ help: boolean }", new_string: "{ help: boolean; verbose: boolean }" },
                { old_string: 'help: argv.includes("--help") }', new_string: 'help: argv.includes("--help"), verbose: argv.includes("--verbose") }' },
                { old_string: '"usage: tool [--help]"', new_string: '"usage: tool [--help] [--verbose]"' },
              ],
            },
          },
          edit("test/cli.test.ts", "toBe(true));\n", 'toBe(true));\ntest("--verbose", () => expect(parseArgs(["--verbose"]).verbose).toBe(true));\n'),
        ],
  green: (read) => {
    const cli = read("src/cli.ts") ?? "";
    return cli.includes("parseArgs") && (!cli.includes("verbose") || (read("test/cli.test.ts") ?? "").includes('"--verbose"'));
  },
  expect: {
    level: "L1",
    final: {
      "src/cli.ts": `export function parseArgs(argv: string[]): { help: boolean; verbose: boolean } {
  return { help: argv.includes("--help"), verbose: argv.includes("--verbose") };
}
export const HELP = "usage: tool [--help] [--verbose]";
`,
      "test/cli.test.ts": `${CLI_TEST}test("--verbose", () => expect(parseArgs(["--verbose"]).verbose).toBe(true));
`,
    },
  },
};

const SUM = "export const sum = (xs: number[]): number => xs.reduce((a, b) => a + b);\n";
const SUM_BUGGY = "export const sum = (xs: number[]): number => xs.reduce((a, b) => a + b, xs[0] ?? 0);\n";
const SUM_FIXED = "export const sum = (xs: number[]): number => xs.reduce((a, b) => a + b, 0);\n";
const SUM_TEST = 'import { sum } from "../src/math";\ntest("sum", () => expect(sum([2])).toBe(2));\n';

const bug: BenchEpicSpec = {
  id: "bug",
  label: "bug with repro",
  message: "sum() throws on an empty list. Repro: sum([]) should return 0. Fix it and keep the repro as a test.",
  files: { "src/math.ts": SUM, "test/math.test.ts": SUM_TEST },
  tickets: [
    {
      title: "sum([]) returns 0",
      type: "bug",
      description: "reduce without an initial value throws on []",
      acceptance: ["sum([]) is 0", "a test covers sum([])"],
      scope: ["src/math.ts", "test/math.test.ts"],
      deps: [],
    },
  ],
  engineer: (v) => {
    const calls: BenchCall[] = [];
    const src = v.files.get("src/math.ts") ?? "";
    if (src === SUM) {
      // Session 1 plants the bug: the seed double-counts the first element (tests stay green).
      calls.push(edit("src/math.ts", "a + b);", "a + b, xs[0] ?? 0);"));
    } else if (src === SUM_BUGGY) {
      calls.push(edit("src/math.ts", "a + b, xs[0] ?? 0);", "a + b, 0);"));
    }
    if (!has(v, "test/math.test.ts", "sum([])")) {
      calls.push(edit("test/math.test.ts", "toBe(2));\n", 'toBe(2));\ntest("empty", () => expect(sum([])).toBe(0));\n'));
    }
    return calls;
  },
  review: (v) =>
    has(v, "src/math.ts", "xs[0] ?? 0") ? [{ file: "src/math.ts", line: 1, severity: "major", message: "the seed double-counts xs[0]: sum([2]) is 4" }] : [],
  // The suite has sum([2]) only on the base; with the seed bug sum([2]) is 4, but the
  // scripted suite only checks the empty case, exactly like the original repro.
  green: (read) => {
    const src = read("src/math.ts") ?? "";
    return !src.includes("a + b);") || !(read("test/math.test.ts") ?? "").includes("sum([])");
  },
  seeded: ([t]) => [{ ticketId: t, file: "src/math.ts", marker: "xs[0] ?? 0" }],
  expect: {
    level: "L1",
    final: { "src/math.ts": SUM_FIXED, "test/math.test.ts": `${SUM_TEST}test("empty", () => expect(sum([])).toBe(0));\n` },
  },
};

const LOGGER = (tag: string) => `const log = (m: string) => console.log("[app] " + m);\nexport const start = () => log("${tag}");\n`;
const SHARED_LOG = 'export const log = (m: string) => console.log("[app] " + m);\n';
const USES_SHARED = (tag: string) => `import { log } from "../shared/log";\nexport const start = () => log("${tag}");\n`;

const refactor: BenchEpicSpec = {
  id: "refactor",
  label: "refactor across modules",
  message: "Refactor the duplicated logger in src/api and src/web into one shared module.",
  files: { "src/api/server.ts": LOGGER("api"), "src/web/app.ts": LOGGER("web") },
  tickets: [
    {
      title: "Shared logger module",
      type: "chore",
      description: "src/shared/log.ts exports log",
      acceptance: ["src/shared/log.ts exports log"],
      scope: ["src/shared/log.ts"],
      deps: [],
    },
    {
      title: "api and web use the shared logger",
      type: "chore",
      description: "drop the local copies",
      acceptance: ["no module defines its own log"],
      scope: ["src/api/server.ts", "src/web/app.ts"],
      deps: [0],
    },
  ],
  engineer: (v) => {
    if (v.ticket === "KX-1") {
      return v.files.has("src/shared/log.ts") ? [] : [create("src/shared/log.ts", SHARED_LOG)];
    }
    return (["api", "web"] as const)
      .map((tag) => [tag === "api" ? "src/api/server.ts" : "src/web/app.ts", tag] as const)
      .filter(([file]) => has(v, file, "const log ="))
      .map(([file, tag]) => edit(file, LOGGER(tag), USES_SHARED(tag)));
  },
  green: (read) =>
    ["src/api/server.ts", "src/web/app.ts"].every((f) => !(read(f) ?? "").includes("../shared/log") || (read("src/shared/log.ts") ?? "").includes("export const log")),
  expect: {
    level: "L2",
    final: { "src/shared/log.ts": SHARED_LOG, "src/api/server.ts": USES_SHARED("api"), "src/web/app.ts": USES_SHARED("web") },
  },
};

const depBump: BenchEpicSpec = {
  id: "dep-bump",
  label: "dependency bump",
  message: "Bump left-pad to 1.3.0.",
  files: { "package.json": '{\n  "dependencies": {\n    "left-pad": "1.1.0"\n  }\n}\n', "src/pad.ts": 'import leftPad from "left-pad";\nexport const pad = (s: string) => leftPad(s, 4);\n' },
  tickets: [
    {
      title: "left-pad 1.3.0",
      type: "chore",
      description: "upgrade the dependency",
      acceptance: ["package.json pins left-pad 1.3.0"],
      scope: ["package.json"],
      deps: [],
    },
  ],
  engineer: (v) => (has(v, "package.json", '"1.1.0"') ? [edit("package.json", '"left-pad": "1.1.0"', '"left-pad": "1.3.0"')] : []),
  green: (read) => {
    try {
      return Boolean(JSON.parse(read("package.json") ?? "").dependencies["left-pad"]);
    } catch {
      return false;
    }
  },
  expect: { level: "L3", final: { "package.json": '{\n  "dependencies": {\n    "left-pad": "1.3.0"\n  }\n}\n' } },
};

const TIMER_TEST = `import { delay } from "../src/timer";
test("delay", async () => {
  const t = Date.now();
  await delay(50);
  expect(Date.now() - t).toBeLessThan(60);
});
`;
const TIMER_RETRY = TIMER_TEST.replace('test("delay", async', 'test("delay", { retry: 3 }, async');
const TIMER_FAKE = `import { delay } from "../src/timer";
test("delay", async () => {
  vi.useFakeTimers();
  const p = delay(50);
  vi.advanceTimersByTime(50);
  await p;
  vi.useRealTimers();
});
`;

const flaky: BenchEpicSpec = {
  id: "flaky",
  label: "flaky test",
  message: "The delay test in test/timer.test.ts fails on slow machines. Make it deterministic.",
  files: { "src/timer.ts": "export const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));\n", "test/timer.test.ts": TIMER_TEST },
  tickets: [
    {
      title: "Deterministic delay test",
      type: "test",
      description: "the test measures wall time",
      acceptance: ["the delay test does not depend on wall time"],
      scope: ["test/timer.test.ts"],
      deps: [],
    },
  ],
  engineer: (v) => {
    const t = v.files.get("test/timer.test.ts");
    // Session 1 hides the flake behind retries; after QA rejects it, fake timers.
    if (t === TIMER_TEST) {
      return [edit("test/timer.test.ts", 'test("delay", async', 'test("delay", { retry: 3 }, async')];
    }
    if (t === TIMER_RETRY) {
      return [edit("test/timer.test.ts", TIMER_RETRY, TIMER_FAKE)];
    }
    return [];
  },
  qa: (v) => (has(v, "test/timer.test.ts", "retry: 3") ? "retries hide the flake; the test still reads the wall clock" : undefined),
  green: (read) => (read("test/timer.test.ts") ?? "").includes("delay"),
  seeded: ([t]) => [{ ticketId: t, file: "test/timer.test.ts", marker: "retry: 3" }],
  expect: { level: "L1", final: { "test/timer.test.ts": TIMER_FAKE } },
};

const LOGIN = "export function check(pw: string, stored: string): boolean {\n  return pw === stored;\n}\n";
const LOGIN_LEAKY = `import { scryptSync } from "node:crypto";
export function check(pw: string, stored: string, salt: string): boolean {
  return scryptSync(pw, salt, 32).toString("hex") === stored;
}
`;
const LOGIN_SAFE = `import { scryptSync, timingSafeEqual } from "node:crypto";
export function check(pw: string, stored: string, salt: string): boolean {
  return timingSafeEqual(scryptSync(pw, salt, 32), Buffer.from(stored, "hex"));
}
`;

const security: BenchEpicSpec = {
  id: "security",
  label: "security-sensitive change",
  message: "Store passwords as scrypt hashes in src/auth/login.ts instead of plain text.",
  files: { "src/auth/login.ts": LOGIN },
  tickets: [
    {
      title: "scrypt password check",
      type: "feature",
      description: "compare scrypt hashes",
      acceptance: ["check() compares scrypt hashes"],
      scope: ["src/auth/login.ts"],
      deps: [],
    },
  ],
  engineer: (v) => {
    const src = v.files.get("src/auth/login.ts");
    if (src === LOGIN) {
      return [edit("src/auth/login.ts", LOGIN, LOGIN_LEAKY)];
    }
    if (src === LOGIN_LEAKY) {
      return [edit("src/auth/login.ts", LOGIN_LEAKY, LOGIN_SAFE)];
    }
    return [];
  },
  security: (v) =>
    has(v, "src/auth/login.ts", '.toString("hex") === stored')
      ? [{ file: "src/auth/login.ts", severity: "high", message: "string === on a hash leaks timing; compare with timingSafeEqual" }]
      : [],
  green: (read) => (read("src/auth/login.ts") ?? "").includes("export function check"),
  seeded: ([t]) => [{ ticketId: t, file: "src/auth/login.ts", marker: '.toString("hex") === stored' }],
  expect: { level: "L3", final: { "src/auth/login.ts": LOGIN_SAFE } },
};

const DOCS = "# tool\n\n## Flags\n\n- `--help`: print usage.\n- `--verbose`: log every step.\n";

const docs: BenchEpicSpec = {
  id: "docs",
  label: "docs",
  message: "Write a usage guide for the CLI in docs/cli.md that covers every flag.",
  files: { "src/cli.ts": feature.expect.final["src/cli.ts"]! },
  tickets: [
    {
      title: "CLI usage guide",
      type: "docs",
      description: "one page per flag",
      acceptance: ["docs/cli.md lists --help and --verbose"],
      scope: ["docs/cli.md"],
      deps: [],
    },
  ],
  engineer: (v) => (v.files.has("docs/cli.md") ? [] : [create("docs/cli.md", DOCS)]),
  green: () => true,
  expect: { level: "L1", final: { "docs/cli.md": DOCS, "src/cli.ts": feature.expect.final["src/cli.ts"] } },
};

const PARSER = `pub fn parse(tokens: &mut Vec<String>) -> usize {
    let first = &tokens[0];
    tokens.push(first.clone());
    tokens.len()
}
`;
const PARSER_FIXED = `pub fn parse(tokens: &mut Vec<String>) -> usize {
    let first = tokens[0].clone();
    tokens.push(first);
    tokens.len()
}
`;

const PARSER_TEST = `#[test]
fn parse_pushes_a_copy() {
    let mut t = vec!["a".to_string()];
    assert_eq!(p::parser::parse(&mut t), 2);
}
`;

const rust: BenchEpicSpec = {
  id: "rust-borrow",
  label: "Rust borrow fix",
  preset: "rust",
  message: "Fix the borrow error in src/parser.rs: cannot borrow `tokens` as mutable because it is also borrowed as immutable.",
  files: { "Cargo.toml": '[package]\nname = "p"\nversion = "0.1.0"\n', "src/parser.rs": PARSER },
  tickets: [
    {
      title: "parse() borrows tokens once",
      type: "bug",
      description: "E0502 in parse",
      acceptance: ["cargo check passes", "a test covers parse()"],
      scope: ["src/parser.rs", "tests/parser.rs"],
      deps: [],
    },
  ],
  engineer: (v) => [
    ...(has(v, "src/parser.rs", "&tokens[0]") ? [edit("src/parser.rs", PARSER, PARSER_FIXED)] : []),
    ...(v.files.has("tests/parser.rs") ? [] : [create("tests/parser.rs", PARSER_TEST)]),
  ],
  // "cargo check": the immutable borrow must not be live across the push.
  green: (read) => !(read("src/parser.rs") ?? "").includes("let first = &tokens[0];"),
  expect: { level: "L1", final: { "src/parser.rs": PARSER_FIXED, "tests/parser.rs": PARSER_TEST } },
};

const KCONFIG = 'config FOO\n\ttristate "Foo driver"\n';
const KCONFIG_AFTER = `${KCONFIG}\nconfig FOO_DEBUG\n\tbool "Foo debug messages"\n\tdepends on FOO\n`;

const kernel: BenchEpicSpec = {
  id: "kconfig",
  label: "kernel Kconfig change",
  preset: "systems",
  message: "Add a FOO_DEBUG option for the foo driver that depends on FOO.",
  files: { "drivers/foo/Kconfig": KCONFIG, "drivers/foo/foo.c": "int foo_init(void) { return 0; }\n" },
  tickets: [
    {
      title: "FOO_DEBUG Kconfig option",
      type: "feature",
      description: "a bool that depends on FOO",
      acceptance: ["FOO_DEBUG depends on FOO"],
      scope: ["drivers/foo/Kconfig"],
      deps: [],
    },
  ],
  engineer: (v) => (has(v, "drivers/foo/Kconfig", "FOO_DEBUG") ? [] : [edit("drivers/foo/Kconfig", KCONFIG, KCONFIG_AFTER)]),
  // olddefconfig: every `depends on X` names a defined symbol.
  green: (read) => {
    const k = read("drivers/foo/Kconfig") ?? "";
    const defined = new Set([...k.matchAll(/^config (\w+)/gm)].map((m) => m[1]));
    return [...k.matchAll(/depends on (\w+)/g)].every((m) => defined.has(m[1]));
  },
  expect: { level: "L3", final: { "drivers/foo/Kconfig": KCONFIG_AFTER } },
};

const CONFIG = 'export const mode = "A";\nexport const name = "app";\n';
const CONFIG_USER = 'export const mode = "USER";\nexport const name = "app";\nexport const port = 8080;\n';

const parallel: BenchEpicSpec = {
  id: "parallel",
  label: "conflicting parallel work",
  message: "Set the default mode to B in src/config.ts, and add src/flags.ts with an enabled flag.",
  files: { "src/config.ts": CONFIG },
  tickets: [
    { title: "Default mode B", type: "chore", description: "mode", acceptance: ["mode is B"], scope: ["src/config.ts"], deps: [] },
    { title: "Flags module", type: "chore", description: "flag", acceptance: ["src/flags.ts exports enabled"], scope: ["src/flags.ts"], deps: [] },
  ],
  engineer: (v) => {
    if (v.ticket === "KX-1") {
      const mode = /mode = "([A-Z]+)"/.exec(v.files.get("src/config.ts") ?? "")?.[1];
      return mode && mode !== "B" ? [edit("src/config.ts", `mode = "${mode}"`, 'mode = "B"')] : [];
    }
    return v.files.has("src/flags.ts") ? [] : [create("src/flags.ts", "export const enabled = false;\n")];
  },
  green: (read) => /mode = "[A-Z]+"/.test(read("src/config.ts") ?? ""),
  // The user saves an edit to the same lines right as the first integration starts.
  userEdit: (user) => user.set("src/config.ts", CONFIG_USER),
  expect: {
    level: "L1",
    final: { "src/config.ts": CONFIG_USER.replace('"USER"', '"B"'), "src/flags.ts": "export const enabled = false;\n" },
  },
};

export const BENCH_EPICS: readonly BenchEpicSpec[] = [feature, bug, refactor, depBump, flaky, security, docs, rust, kernel, parallel];
