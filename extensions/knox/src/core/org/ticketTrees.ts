/**
 * Which trees a ticket works in (ORG-190). A ticket keeps the kind it started
 * with: a checkout found on disk is reopened as what it is, whatever the
 * default says now. `release` and `gc` cover both kinds.
 */

import fs from "node:fs";
import path from "node:path";

import { localPathOrUriToPath } from "../util/pathToUri";
import { createCheckpointTicketWorktreeManager, isCheckpointTree, type CheckpointTreeOptions } from "./checkpointTrees";
import type { TreeKind } from "./ports";
import { createGitTicketWorktreeManager, ticketWorktreePath, type TicketWorktreeManager } from "./worktrees";

/** Changes only when the ORG-192 gate passes. */
export const DEFAULT_TREES: TreeKind = "git";

export function createTicketWorktreeManager(kind: TreeKind, options: CheckpointTreeOptions): TicketWorktreeManager {
  const git = createGitTicketWorktreeManager(options);
  const checkpoint = createCheckpointTicketWorktreeManager(options);
  const chosen = kind === "checkpoint" ? checkpoint : git;
  const root = localPathOrUriToPath(options.workspaceDir);
  const onDisk = (ticketId: string): TicketWorktreeManager => {
    const at = ticketWorktreePath(root, ticketId, options.globalDir);
    return isCheckpointTree(at) ? checkpoint : fs.existsSync(path.join(at, ".git")) ? git : chosen;
  };
  const of = (w: { source?: TreeKind }) => (w.source === "checkpoint" ? checkpoint : git);
  return {
    open: (ticket) => onDisk(ticket.id).open(ticket),
    capture: (w) => of(w).capture(w),
    versions: (w, paths) => of(w).versions(w, paths),
    rebase: (w, files) => of(w).rebase(w, files),
    release: (id) => onDisk(id).release(id),
    async gc(store) {
      // Checkpoint trees first: what is left on disk afterwards is git's.
      const ours = await checkpoint.gc(store);
      return [...new Set([...ours, ...(await git.gc(store))])].sort();
    },
  };
}
