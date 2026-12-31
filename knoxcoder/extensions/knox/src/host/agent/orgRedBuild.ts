/**
 * ORG-111: which user terminal commands count as a red build for on-call.
 *
 * Only the user's own shell (not agent or seat jobs, which run in their own
 * worktrees), only a non-zero exit with a build or test classification, and
 * at most one report per command line per `DEBOUNCE_MS`. Core decides the
 * rest (`org/redBuild`: a department landing to blame, and the department's
 * verify reproduces it).
 */

import type { OrgRedBuildRequest } from 'core/protocol/org';

import type { TerminalCommandRecord } from './TerminalMonitor';

export const ORG_RED_BUILD_DEBOUNCE_MS = 60_000;

export function orgRedBuildRequest(record: TerminalCommandRecord): OrgRedBuildRequest | undefined {
  if (record.source !== 'terminal' || record.exitCode === null || record.exitCode === 0) {
    return undefined;
  }
  const category = record.errors.find((e) => e.category === 'build' || e.category === 'test')?.category;
  if (!category || !record.command.trim()) {
    return undefined;
  }
  return { command: record.command.trim(), output: record.output.slice(-8_000), exitCode: record.exitCode, category };
}

/** Drops repeats of the same command inside the debounce window. */
export function createOrgRedBuildFilter(now: () => number = Date.now, windowMs = ORG_RED_BUILD_DEBOUNCE_MS) {
  const last = new Map<string, number>();
  return (record: TerminalCommandRecord): OrgRedBuildRequest | undefined => {
    const req = orgRedBuildRequest(record);
    if (!req) {
      return undefined;
    }
    const t = now();
    const prev = last.get(req.command);
    if (prev !== undefined && t - prev < windowMs) {
      return undefined;
    }
    last.set(req.command, t);
    return req;
  };
}
