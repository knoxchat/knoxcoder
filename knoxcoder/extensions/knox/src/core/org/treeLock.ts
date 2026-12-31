/**
 * One writer on the user's tree per org store (ORG-111): the merge queue's
 * lands and the SRE's reverts never interleave. A plain promise chain, keyed
 * by the store path like the merge queue itself.
 */

import type { Department } from "./department";

const chains = new Map<string, Promise<unknown>>();

export function withTreeLock<T>(dep: Pick<Department, "store" | "repo">, fn: () => Promise<T>): Promise<T> {
  // ORG-141: one writer per repo tree.
  const key = `${dep.store.info.path}#${dep.repo ?? ""}`;
  const prev = chains.get(key) ?? Promise.resolve();
  const run = prev.then(fn, fn);
  const tail = run.catch(() => undefined);
  chains.set(key, tail);
  void tail.then(() => {
    if (chains.get(key) === tail) {
      chains.delete(key);
    }
  });
  return run;
}
