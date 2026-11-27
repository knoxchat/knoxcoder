/**
 * Short first-turn "codebase card" for kernel / QEMU / Cargo / app trees
 * (HL-28 / RL-09 / P1.1).
 *
 * Injected as a system message. Never dumps `.config` or lockfiles.
 */

import type { IDE } from "..";
import {
  detectWorkspaceKind,
  RUST_VERIFY_COMMAND,
  type WorkspaceKind,
} from "../config/agentProfile";
import {
  nodePackageManager,
  nodeRunCommand,
} from "../config/verifyDiscovery";
import { joinPathsToUri } from "../util/uri";
import {
  formatMsrvLine,
  formatPinnedCratesBlock,
  parseRustToolchain,
} from "./cargoCard";
import { getTurnScope } from "./turnScope";

export const CODEBASE_CARD_MARKER = "Codebase Card";

const FILE_TYPE_DIRECTORY = 2;

const ARCH_FROM_CONFIG: Array<[RegExp, string]> = [
  [/^CONFIG_X86_64=y/m, "x86_64"],
  [/^CONFIG_ARM64=y/m, "arm64"],
  [/^CONFIG_RISCV=y/m, "riscv"],
  [/^CONFIG_LOONGARCH=y/m, "loongarch"],
  [/^CONFIG_PPC64=y/m, "powerpc"],
  [/^CONFIG_SPARC64=y/m, "sparc"],
  [/^CONFIG_S390=y/m, "s390"],
  [/^CONFIG_MIPS=y/m, "mips"],
  [/^CONFIG_ARC=y/m, "arc"],
  [/^CONFIG_X86=y/m, "x86"],
  [/^CONFIG_ARM=y/m, "arm"],
];

export function setCodebaseCardInject(card: string): void {
  getTurnScope().codebaseCard = card.trim();
}

export function formatCodebaseCardInject(): string {
  return getTurnScope().codebaseCard;
}

export function resetCodebaseCardForTests(): void {
  getTurnScope().codebaseCard = "";
}

export interface CargoManifestInfo {
  name?: string;
  edition?: string;
  rustVersion?: string;
  workspaceMembers: string[];
}

function tomlSection(text: string, header: string): string {
  const re = new RegExp(`^\\[${header.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\]\\s*$`, "im");
  const match = re.exec(text);
  if (!match || match.index === undefined) {
    return "";
  }
  const start = match.index + match[0].length;
  const rest = text.slice(start);
  const next = rest.search(/^\[[^\]]+\]\s*$/m);
  return next < 0 ? rest : rest.slice(0, next);
}

function tomlString(section: string, key: string): string | undefined {
  const match = section.match(
    new RegExp(`^\\s*${key}\\s*=\\s*"([^"]+)"`, "m"),
  );
  return match?.[1];
}

function tomlStringList(section: string, key: string): string[] {
  const match = section.match(
    new RegExp(`^\\s*${key}\\s*=\\s*\\[([^\\]]*)\\]`, "ms"),
  );
  if (!match) {
    return [];
  }
  return [...match[1].matchAll(/"([^"]+)"/g)].map((item) => item[1]);
}

function memberName(pathOrName: string): string {
  const cleaned = pathOrName.replace(/\\/g, "/").replace(/\/+$/, "");
  const slash = cleaned.lastIndexOf("/");
  return slash >= 0 ? cleaned.slice(slash + 1) : cleaned;
}

/** Best-effort `[package]` / `[workspace]` fields from a Cargo.toml snippet. */
export function parseCargoManifest(text: string): CargoManifestInfo {
  const pkg = tomlSection(text, "package");
  const workspace = tomlSection(text, "workspace");
  const workspacePkg = tomlSection(text, "workspace.package");
  const members = tomlStringList(workspace, "members").map(memberName);
  return {
    name: tomlString(pkg, "name"),
    edition: tomlString(pkg, "edition") ?? tomlString(workspacePkg, "edition"),
    rustVersion:
      tomlString(pkg, "rust-version") ?? tomlString(workspacePkg, "rust-version"),
    workspaceMembers: members.filter(Boolean),
  };
}

export function inferArchFromConfig(configText: string): string | undefined {
  const slice = configText.slice(0, 32_000);
  for (const [re, arch] of ARCH_FROM_CONFIG) {
    if (re.test(slice)) {
      return arch;
    }
  }
  return undefined;
}

export interface NodePackageInfo {
  name?: string;
  scripts: Record<string, string>;
}

export function parseNodePackage(text: string): NodePackageInfo {
  try {
    const parsed = JSON.parse(text) as {
      name?: unknown;
      scripts?: unknown;
    };
    const scripts =
      parsed.scripts && typeof parsed.scripts === "object"
        ? Object.fromEntries(
            Object.entries(parsed.scripts as Record<string, unknown>).filter(
              (entry): entry is [string, string] => typeof entry[1] === "string",
            ),
          )
        : {};
    return {
      name: typeof parsed.name === "string" ? parsed.name : undefined,
      scripts,
    };
  } catch {
    return { scripts: {} };
  }
}

function nodeScriptLine(
  pkg: NodePackageInfo,
  manager: ReturnType<typeof nodePackageManager>,
  key: "test" | "lint" | "build",
): string {
  if (typeof pkg.scripts[key] !== "string") {
    return "";
  }
  const silent = key === "test";
  return `${key}: \`${nodeRunCommand(manager, key, silent)}\``;
}

export function buildCodebaseCard(input: {
  entryNames: string[];
  topDirs?: string[];
  configText?: string;
  cargoToml?: string;
  cargoLock?: string;
  rustToolchain?: boolean;
  rustToolchainText?: string;
  clippyToml?: boolean;
  rustfmtToml?: boolean;
  packageJson?: string;
  pyproject?: string;
  kind?: WorkspaceKind;
}): string {
  const names = input.entryNames;
  const kind = input.kind ?? detectWorkspaceKind(names);
  if (!kind) {
    return "";
  }

  const dirs = (input.topDirs ?? names.filter((n) => !n.includes(".")))
    .filter((n) => n && n !== "." && !n.startsWith("."))
    .slice(0, 24);
  const dirList = dirs.length ? dirs.map((d) => `${d}/`).join(" ") : "(unknown)";

  if (kind === "editor") {
    return [
      `## ${CODEBASE_CARD_MARKER}`,
      "This workspace looks like KnoxCoder (src/vs + extensions/knox).",
      "Build the Knox extension: `gulp compile-extension:knox`. Refresh natives: `gulp compile-extension-knox-native`. Launch: `scripts/code.sh`.",
      `Top-level dirs: ${dirList}`,
      "Search with builtin_exact_search path (extensions/knox or src/vs/workbench/contrib/knox) and fileType ts.",
      "Prefer builtin_lsp go-to-definition over guessing. Do not dump lockfiles.",
    ].join("\n");
  }

  if (kind === "node") {
    const pkg = parseNodePackage(input.packageJson ?? "");
    const manager = nodePackageManager(names);
    const crate = pkg.name ? `${pkg.name} (${manager})` : `Node project (${manager})`;
    const scripts = (["test", "lint", "build"] as const)
      .map((key) => nodeScriptLine(pkg, manager, key))
      .filter(Boolean);
    return [
      `## ${CODEBASE_CARD_MARKER}`,
      `This workspace looks like a Node/JS app: ${crate}.`,
      scripts.length
        ? `Scripts: ${scripts.join("; ")}.`
        : "Scripts: none of test/lint/build at package.json root.",
      `Top-level dirs: ${dirList}`,
      "Search with builtin_exact_search (narrow path/fileType). Prefer builtin_lsp definition/references before inventing APIs.",
      "Do not dump lockfiles into context.",
    ].join("\n");
  }

  if (kind === "python") {
    const py = input.pyproject ?? "";
    const tools = [
      names.includes("pytest.ini") || /\[tool\.pytest\b/.test(py) ? "pytest" : "",
      names.includes("ruff.toml") || /\[tool\.ruff\b/.test(py) ? "ruff" : "",
      names.includes("mypy.ini") || /\[tool\.mypy\b/.test(py) ? "mypy" : "",
    ].filter(Boolean);
    return [
      `## ${CODEBASE_CARD_MARKER}`,
      "This workspace looks like a Python project.",
      tools.length
        ? `Tools: ${tools.join(", ")}. Oracle: \`python -m pytest -q\`.`
        : "Oracle: `python -m pytest -q` if tests exist.",
      `Top-level dirs: ${dirList}`,
      "Search with builtin_exact_search fileType py. Prefer builtin_lsp.",
    ].join("\n");
  }

  if (kind === "go") {
    return [
      `## ${CODEBASE_CARD_MARKER}`,
      "This workspace looks like a Go module (`go.mod`).",
      "Oracle: `go test ./...`. Prefer builtin_lsp for definitions.",
      `Top-level dirs: ${dirList}`,
      "Search with builtin_exact_search fileType go.",
    ].join("\n");
  }

  if (kind === "cmake") {
    return [
      `## ${CODEBASE_CARD_MARKER}`,
      "This workspace looks like a CMake project (CMakeLists.txt, not a kernel tree).",
      "Build: `cmake -S . -B build && cmake --build build`. Prefer builtin_build.",
      `Top-level dirs: ${dirList}`,
      "Search with builtin_exact_search fileType c / cpp.",
    ].join("\n");
  }

  if (kind === "cargo") {
    const manifest = parseCargoManifest(input.cargoToml ?? "");
    const crate =
      manifest.name && manifest.edition
        ? `${manifest.name} (edition ${manifest.edition})`
        : manifest.name
          ? manifest.name
          : manifest.edition
            ? `edition ${manifest.edition}`
            : "Cargo crate";
    const members = manifest.workspaceMembers.length
      ? manifest.workspaceMembers.join(", ")
      : "none (single crate)";
    const extras = [
      input.rustToolchain || input.rustToolchainText
        ? "rust-toolchain.toml"
        : "",
      input.clippyToml ? "clippy.toml" : "",
      input.rustfmtToml ? "rustfmt.toml" : "",
    ].filter(Boolean);
    const extraLine = extras.length
      ? `Toolchain files: ${extras.join(", ")}`
      : "Toolchain files: none at repo root";
    const toolchain = parseRustToolchain(input.rustToolchainText ?? "");
    const msrv = formatMsrvLine({
      rustVersion: manifest.rustVersion,
      toolchainChannel: toolchain.channel,
      hasToolchainFile: Boolean(
        input.rustToolchain || input.rustToolchainText,
      ),
    });
    const pinned = formatPinnedCratesBlock(
      input.cargoToml ?? "",
      input.cargoLock,
    );
    return [
      `## ${CODEBASE_CARD_MARKER}`,
      `This workspace looks like a Cargo crate / workspace: ${crate}.`,
      `Workspace members: ${members}.`,
      extraLine,
      msrv,
      pinned,
      `Oracle: builtin_build → \`${RUST_VERIFY_COMMAND}\`. Do not cargo clean.`,
      "Search with builtin_exact_search: fileType rust and path src/ (or a crate member).",
      "Prefer rust-analyzer hover / go-to-definition over guessing method names.",
    ]
      .filter(Boolean)
      .join("\n");
  }

  if (kind === "qemu") {
    return [
      `## ${CODEBASE_CARD_MARKER}`,
      "This workspace looks like QEMU (meson.build + target/accel/hw).",
      "Build: `ninja -C build` or `meson compile -C build`. Prefer builtin_build.",
      `Top-level dirs: ${dirList}`,
      "Search with builtin_exact_search path (e.g. target/i386/) and fileType c.",
      "Who owns a path: builtin_maintainers lookup. Do not dump pc-bios/ blobs into context. Use builtin_pty_* for qemu-system serial.",
    ].join("\n");
  }

  const arch = inferArchFromConfig(input.configText ?? "") ?? "x86_64";
  return [
    `## ${CODEBASE_CARD_MARKER}`,
    "This workspace looks like a Linux kernel (Kconfig + Makefile/arch).",
    `Build: \`make ARCH=${arch}\` (or knoxchat.verifyCommand). Prefer builtin_build. Do not run make mrproper/clean unless asked.`,
    `Top-level dirs: ${dirList}`,
    'Search with builtin_exact_search: prefer path (e.g. "mm/") and fileType "c".',
    "Who owns a path: builtin_maintainers lookup (do not dump MAINTAINERS).",
    "clangd needs compile_commands.json (bear -- make, or scripts/clang-tools). If missing, use tags (`make tags`) or grep.",
  ].join("\n");
}

async function readOptionalFile(
  ide: IDE,
  root: string,
  name: string,
  maxLines?: number,
): Promise<string> {
  try {
    const uri = joinPathsToUri(root, name);
    if (!(await ide.fileExists(uri))) {
      return "";
    }
    const raw = await ide.readFile(uri);
    return typeof maxLines === "number"
      ? raw.split("\n").slice(0, maxLines).join("\n")
      : raw;
  } catch {
    return "";
  }
}

async function fileExistsQuiet(
  ide: IDE,
  root: string,
  name: string,
): Promise<boolean> {
  try {
    return await ide.fileExists(joinPathsToUri(root, name));
  } catch {
    return false;
  }
}

function cardReadFlags(kind: WorkspaceKind): {
  config: boolean;
  cargo: boolean;
  node: boolean;
  python: boolean;
} {
  return {
    config: kind === "kernel",
    cargo: kind === "cargo",
    node: kind === "node" || kind === "editor",
    python: kind === "python",
  };
}

export async function loadCodebaseCard(ide: IDE): Promise<string> {
  const dirs = await ide.getWorkspaceDirs();
  const root = dirs[0];
  if (!root || typeof ide.listDir !== "function") {
    return "";
  }
  let entries: [string, number][] = [];
  try {
    entries = await ide.listDir(root);
  } catch {
    return "";
  }
  const entryNames = entries.map(([name]) => name);
  const kind = detectWorkspaceKind(entryNames);
  if (!kind) {
    return "";
  }

  const flags = cardReadFlags(kind);
  const [
    configText,
    cargoToml,
    cargoLock,
    rustToolchainToml,
    rustToolchainPlain,
    packageJson,
    pyproject,
    clippyToml,
    rustfmtToml,
  ] = await Promise.all([
    flags.config ? readOptionalFile(ide, root, ".config", 400) : "",
    flags.cargo ? readOptionalFile(ide, root, "Cargo.toml") : "",
    flags.cargo ? readOptionalFile(ide, root, "Cargo.lock") : "",
    flags.cargo ? readOptionalFile(ide, root, "rust-toolchain.toml") : "",
    flags.cargo ? readOptionalFile(ide, root, "rust-toolchain") : "",
    flags.node ? readOptionalFile(ide, root, "package.json") : "",
    flags.python ? readOptionalFile(ide, root, "pyproject.toml") : "",
    flags.cargo ? fileExistsQuiet(ide, root, "clippy.toml") : false,
    flags.cargo ? fileExistsQuiet(ide, root, "rustfmt.toml") : false,
  ]);
  const rustToolchainText = rustToolchainToml || rustToolchainPlain;

  const topDirs = entries
    .filter(([, type]) => type === FILE_TYPE_DIRECTORY)
    .map(([name]) => name);

  return buildCodebaseCard({
    entryNames,
    topDirs,
    configText,
    cargoToml,
    cargoLock,
    rustToolchain: Boolean(rustToolchainText),
    rustToolchainText,
    clippyToml,
    rustfmtToml,
    packageJson,
    pyproject,
    kind,
  });
}
