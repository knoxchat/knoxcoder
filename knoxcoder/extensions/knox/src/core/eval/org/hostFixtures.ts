/**
 * Real-host fixtures (ORG-161): a git repo on disk with an installed
 * dependency, an IDE over the real file system and `git`, and a model that
 * answers per seat. Nothing in the department is faked: worktrees, queue
 * trees, the command verifier, the lander, and the seat gate are the host's.
 */

import { exec, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import type { ChatMessage, IDE, ILLM, Tool } from "../..";
import { createNewFileTool, editFileTool, readFileTool } from "../../tools/index";
import { workflowEnvFor, type Department } from "../../org/department";
import { createHostDepartment, type HostDepartmentOptions } from "../../org/host";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import { localPathOrUriToPath, localPathToUri } from "../../util/pathToUri";
import { createScriptedLlm, type ScriptedTurn } from "../harness";

export const json = (value: unknown): ScriptedTurn => ({ content: `\`\`\`json\n${JSON.stringify(value)}\n\`\`\`` });
export const call = (name: string, args: Record<string, unknown>): ScriptedTurn => ({ toolCalls: [{ name, args }] });

export function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false", ...args], { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
}

export interface HostRepo {
  tmp: string;
  root: string;
  globalDir: string;
  write(rel: string, text: string): void;
  read(rel: string): string;
}

/** `npm test` = `node test.js`, which needs the untracked dependency `dep`. */
export function makeRepo(extra: Record<string, string> = {}, options: { git?: boolean } = {}): HostRepo {
  const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "knox-host-org-")));
  const root = path.join(tmp, "repo");
  const write = (rel: string, text: string) => {
    const at = path.join(root, rel);
    fs.mkdirSync(path.dirname(at), { recursive: true });
    fs.writeFileSync(at, text);
  };
  const files: Record<string, string> = {
    "package.json": `${JSON.stringify({ name: "app", private: true, scripts: { test: "node test.js" } })}\n`,
    ".gitignore": "node_modules/\n",
    "src/greet.js": "exports.greet = () => require('dep').hello;\n",
    "test.js": "const { greet } = require('./src/greet');\nif (greet() !== 'hi') { console.error('1 failing'); process.exit(1); }\nconsole.log('1 passing');\n",
    ...extra,
  };
  for (const [rel, text] of Object.entries(files)) {
    write(rel, text);
  }
  if (options.git !== false) {
    git(tmp, "init", "-q", "-b", "main", "repo");
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "init");
  }
  write("node_modules/dep/package.json", '{"name":"dep","version":"1.0.0","main":"index.js"}');
  write("node_modules/dep/index.js", "exports.hello = 'hi';\n");
  return { tmp, root, globalDir: path.join(tmp, "global"), write, read: (rel) => fs.readFileSync(path.join(root, rel), "utf8") };
}

/** Windows frees a killed process's files a moment after it ends. */
export async function removeRepo(repo: HostRepo): Promise<void> {
  for (let i = 0; ; i++) {
    try {
      fs.rmSync(repo.tmp, { recursive: true, force: true });
      return;
    } catch (error) {
      if (i >= 8 || process.platform !== "win32") {
        throw error;
      }
      await new Promise((resolve) => setTimeout(resolve, 100 * (i + 1)));
    }
  }
}

/** The host IDE's git / file behaviour (`VsCodeIde.subprocess`, same buffer cap). */
export function realIde(root: string, options: { maxBuffer?: number; settings?: Record<string, unknown>; toasts?: string[]; roots?: string[] } = {}): IDE {
  const snapshots = new Map<string, Map<string, Buffer | undefined>>();
  const p = localPathOrUriToPath;
  return {
    getWorkspaceDirs: async () => (options.roots ?? [root]).map((r) => localPathToUri(r)),
    getGitRootPath: async (dir: string) => execFileSync("git", ["rev-parse", "--show-toplevel"], { cwd: p(dir), encoding: "utf8" }).trim(),
    getIdeInfo: async () => ({ remoteName: "local" }),
    getIdeSettings: async () => ({ orgEnabled: true, orgPreset: "standard", ...options.settings }),
    getCurrentFile: async () => undefined,
    openFile: async () => {},
    saveFile: async () => {},
    getProblems: async () => [],
    getSearchResults: async () => "No matches found",
    showToast: async (_type: string, message: string) => {
      options.toasts?.push(message);
      return undefined;
    },
    subprocess: (command: string, cwd?: string) =>
      new Promise<[string, string]>((resolve, reject) => {
        exec(command, { cwd: cwd ? p(cwd) : root, maxBuffer: options.maxBuffer ?? 128 * 1024 * 1024 }, (error, stdout, stderr) => (error ? reject(stderr || error.message) : resolve([stdout, stderr])));
      }),
    readFile: async (uri: string) => fs.readFileSync(p(uri), "utf8"),
    writeFile: async (uri: string, text: string) => {
      fs.mkdirSync(path.dirname(p(uri)), { recursive: true });
      fs.writeFileSync(p(uri), text);
    },
    fileExists: async (uri: string) => fs.existsSync(p(uri)),
    removeFile: async (uri: string) => fs.rmSync(p(uri), { force: true }),
    listDir: async (uri: string) => fs.readdirSync(p(uri), { withFileTypes: true }).map((e) => [e.name, e.isDirectory() ? 2 : 1]),
    createLandingCheckpoint: async ({ root, paths }: { root: string; paths: readonly string[] }) => {
      const snap = new Map<string, Buffer | undefined>();
      for (const rel of paths) {
        snap.set(rel, fs.existsSync(path.join(root, rel)) ? fs.readFileSync(path.join(root, rel)) : undefined);
      }
      const id = `cp-${snapshots.size + 1}`;
      snapshots.set(id, snap);
      return { id };
    },
    restoreLandingCheckpoint: async ({ root, checkpointId, paths }: { root: string; checkpointId: string; paths: readonly string[] }) => {
      for (const rel of paths) {
        const bytes = snapshots.get(checkpointId)?.get(rel);
        if (bytes === undefined) {
          fs.rmSync(path.join(root, rel), { force: true });
        } else {
          fs.writeFileSync(path.join(root, rel), bytes);
        }
      }
      return { success: snapshots.has(checkpointId) };
    },
  } as unknown as IDE;
}

/** One model, scripted per seat (the seat id is in the charter prompt). */
export function seatModel(scripts: Record<string, ScriptedTurn[]>, onTurn?: (seat: string) => void): ILLM {
  const llms = new Map(Object.entries(scripts).map(([seat, turns]) => [seat, createScriptedLlm(turns)]));
  return {
    title: "scripted",
    model: "scripted",
    streamChat: async function* (messages: ChatMessage[], signal: AbortSignal, options?: { tools?: Tool[] }) {
      const seat = /You hold seat "([^"]+)"/.exec(String(messages[0]?.content))?.[1] ?? "?";
      onTurn?.(seat);
      yield* (llms.get(seat) ?? createScriptedLlm([{ content: "(no script)" }])).streamChat(messages, signal, options);
    },
  } as unknown as ILLM;
}

export async function openHost(
  repo: HostRepo,
  llm: ILLM,
  options: Partial<Pick<HostDepartmentOptions, "signal" | "verifyCommand" | "confirmRedBaseline" | "run" | "log">> & { ide?: IDE; org?: unknown } = {},
): Promise<{ dep: Department; store: OrgStore }> {
  const store = await openOrgStore({ workspaceDir: repo.root, globalDir: repo.globalDir });
  const built = buildOrgChart(options.org, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  const dep = await createHostDepartment({
    ide: options.ide ?? realIde(repo.root),
    workspaceDir: repo.root,
    llm,
    tools: [readFileTool, editFileTool, createNewFileTool],
    permissionMode: "fullAuto",
    board: { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), warnings: [] },
    runId: "t",
    signal: options.signal ?? new AbortController().signal,
    verifyCommand: options.verifyCommand,
    confirmRedBaseline: options.confirmRedBaseline,
    run: options.run,
    log: options.log,
    globalDir: repo.globalDir,
    memory: false,
    recipes: false,
  });
  return { dep, store };
}
