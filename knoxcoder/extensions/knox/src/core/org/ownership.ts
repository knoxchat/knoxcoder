/**
 * Ownership map (ORG-008).
 *
 * Path → owning team and Tech Lead seat. Two sources, in order:
 *  1. Declared: team `ownedPaths` globs from the org chart. The most specific
 *     glob wins (more literal characters, then fewer wildcards, then team
 *     order), so `src/auth/**` beats `src/**` beats `**`.
 *  2. Learned: the seat that most recently landed a green change touching the
 *     path, then the same directory, then each parent directory (a walk up
 *     the path tree). Only consulted when no declared glob names a lead.
 *
 * Lexical and deterministic (I-1): glob regex, path prefixes, timestamps.
 * Landing records come from org events (ORG-029) and checkpoint history; this
 * module only takes the plain records.
 */

import { globToRegExp } from "../tools/globMatch";
import type { OrgChart } from "./orgChart";
import type { Team } from "./types";

export interface OwnershipRule {
  team: string;
  lead?: string;
  glob: string;
  re: RegExp;
  specificity: [number, number, number];
}

/** A green or red landing, as recorded by the Release seat. */
export interface LandingRecord {
  seat: string;
  team?: string;
  paths: readonly string[];
  green: boolean;
  at: number;
}

export type OwnerSource = "declared" | "learned" | "none";

export interface Owner {
  team?: string;
  /** Reviewer seat: the team lead (declared) or the last green lander (learned). */
  seat?: string;
  source: OwnerSource;
  /** The glob (declared) or path prefix (learned) that matched. */
  matched?: string;
}

function normalizePath(p: string): string {
  return p.replace(/\\/g, "/").replace(/^\.\/+/, "").replace(/\/+/g, "/").replace(/\/$/, "");
}

/** Anchored glob test on the whole relative path (no basename fallback). */
export function pathMatchesGlob(relPath: string, glob: string): boolean {
  return globToRegExp(glob).test(normalizePath(relPath));
}

function specificityOf(glob: string, teamIndex: number): [number, number, number] {
  const literal = glob.replace(/\*\*|\*|\?/g, "").length;
  const wildcards = (glob.match(/\*\*|\*|\?/g) ?? []).length;
  return [literal, -wildcards, -teamIndex];
}

function compareSpecificity(a: [number, number, number], b: [number, number, number]): number {
  for (let i = 0; i < 3; i++) {
    if (a[i] !== b[i]) {
      return b[i] - a[i];
    }
  }
  return 0;
}

export function ownershipRules(teams: readonly Team[]): OwnershipRule[] {
  const rules: OwnershipRule[] = [];
  teams.forEach((team, index) => {
    for (const glob of team.ownedPaths) {
      rules.push({
        team: team.id,
        lead: team.lead,
        glob,
        re: globToRegExp(glob),
        specificity: specificityOf(glob, index),
      });
    }
  });
  return rules.sort((a, b) => compareSpecificity(a.specificity, b.specificity));
}

/** Directory chain from the file itself up to the root: a/b/c.ts, a/b, a, "". */
function pathChain(relPath: string): string[] {
  const parts = normalizePath(relPath).split("/").filter(Boolean);
  const out: string[] = [];
  for (let n = parts.length; n >= 0; n--) {
    out.push(parts.slice(0, n).join("/"));
  }
  return out;
}

/**
 * Index of the newest green landing per path and per directory. Red landings
 * are ignored: a revert does not make someone an owner.
 */
export class LearnedOwnership {
  private readonly byPrefix = new Map<string, LandingRecord>();

  constructor(records: Iterable<LandingRecord> = []) {
    for (const record of records) {
      this.add(record);
    }
  }

  add(record: LandingRecord): void {
    if (!record.green) {
      return;
    }
    for (const p of record.paths) {
      for (const prefix of pathChain(p)) {
        if (prefix === "") {
          continue; // the repo root says nothing about who knows a file
        }
        const prev = this.byPrefix.get(prefix);
        if (
          !prev ||
          record.at > prev.at ||
          (record.at === prev.at && record.seat < prev.seat)
        ) {
          this.byPrefix.set(prefix, record);
        }
      }
    }
  }

  /** Most specific prefix with a green landing, or undefined. */
  lookup(relPath: string): { record: LandingRecord; prefix: string } | undefined {
    for (const prefix of pathChain(relPath)) {
      const record = this.byPrefix.get(prefix);
      if (record) {
        return { record, prefix };
      }
    }
    return undefined;
  }
}

export class OwnershipMap {
  readonly rules: OwnershipRule[];

  constructor(
    teams: readonly Team[],
    private readonly learned: LearnedOwnership = new LearnedOwnership(),
  ) {
    this.rules = ownershipRules(teams);
  }

  static fromChart(chart: OrgChart, landings: Iterable<LandingRecord> = []): OwnershipMap {
    return new OwnershipMap(chart.teams, new LearnedOwnership(landings));
  }

  /** The most specific declared rule for a path, if any. */
  declared(relPath: string): OwnershipRule | undefined {
    const p = normalizePath(relPath);
    return this.rules.find((r) => r.re.test(p));
  }

  ownerOf(relPath: string): Owner {
    const rule = this.declared(relPath);
    if (rule?.lead) {
      return { team: rule.team, seat: rule.lead, source: "declared", matched: rule.glob };
    }
    const hit = this.learned.lookup(relPath);
    if (hit) {
      return {
        team: rule?.team ?? hit.record.team,
        seat: hit.record.seat,
        source: "learned",
        matched: hit.prefix,
      };
    }
    if (rule) {
      return { team: rule.team, source: "declared", matched: rule.glob };
    }
    return { source: "none" };
  }

  /**
   * Owners for a change set, grouped by team. A path with no owner is under
   * `unowned` and needs a second engineer seat as reviewer.
   */
  ownersOf(paths: readonly string[]): { owners: Map<string, Owner & { paths: string[] }>; unowned: string[] } {
    const owners = new Map<string, Owner & { paths: string[] }>();
    const unowned: string[] = [];
    for (const p of [...new Set(paths.map(normalizePath))].sort()) {
      const owner = this.ownerOf(p);
      if (!owner.seat) {
        unowned.push(p);
        continue;
      }
      const key = `${owner.team ?? ""}\u0000${owner.seat}`;
      const entry = owners.get(key);
      if (entry) {
        entry.paths.push(p);
      } else {
        owners.set(key, { ...owner, paths: [p] });
      }
    }
    return { owners, unowned };
  }
}
