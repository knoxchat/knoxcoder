/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * Settings → Department (ORG-170). Mirrors the settings types in `extensions/knox/src/core/protocol/org.ts`.
 * Parsing is defensive: a bad field falls back instead of taking the page down. Core validates every edit.
 */

export const ORG_PRESET_SETTINGS = ['auto', 'solo', 'standard', 'systems', 'rust'] as const;
export const ORG_SEAT_TIERS = ['low', 'mid', 'top'] as const;
export const ORG_ROLE_IDS = ['head-of-engineering', 'product-manager', 'architect', 'engineering-manager', 'tech-lead', 'engineer', 'qa', 'security', 'release', 'sre', 'writer', 'librarian', 'scout'] as const;

export interface IKnoxOrgHostSettings {
	enabled: boolean;
	preset: string;
	gitHosted: boolean;
	recipeReplay: boolean;
	verifyCommand: string;
}

export type KnoxOrgConfigPath = (string | number)[];

export type KnoxOrgConfigOp =
	| { op: 'set'; path: KnoxOrgConfigPath; value: unknown }
	| { op: 'add'; path: KnoxOrgConfigPath; value: unknown }
	| { op: 'unset'; path: KnoxOrgConfigPath };

export interface IKnoxOrgConfigTeam {
	id: string;
	name: string;
	lead?: string;
	owns: string[];
}

export interface IKnoxOrgConfigSeat {
	id?: string;
	charter: string;
	team?: string;
	tier?: string;
	model?: string;
	holder: 'agent' | 'human';
	slaHours?: number;
	budgetTokens?: number;
	onDemand: boolean;
	background: boolean;
	count?: number;
}

export interface IKnoxOrgConfigCharter {
	name: string;
	description: string;
	role: string;
	tier: string;
	readonly: boolean;
	authority: string[];
	writeScope?: string[];
	model?: string;
	origin: string;
	candidate: boolean;
	uri: string;
	seats: string[];
}

export interface IKnoxOrgHeadcount {
	seatsInFlight: number;
	worktrees: number;
	background: number;
}

export interface IKnoxOrgConfig {
	workspace?: string;
	problem?: string;
	file: { path: string; uri?: string; exists: boolean; hash: string };
	errors: string[];
	warnings: string[];
	preset: string;
	filePreset?: string;
	headcount: IKnoxOrgHeadcount;
	headcountCaps: IKnoxOrgHeadcount;
	epicTokens: number;
	worktree: { setup?: string; link: string[]; linkDependencies: boolean; trees?: 'git' | 'checkpoint' };
	riskyPaths: string[];
	builtinRiskyPaths: string[];
	dependencies: { allowLicenses: string[]; denyLicenses: string[]; builtinAllow: string[]; builtinDeny: string[]; auditNpm: boolean; auditCargo: boolean };
	models: { low: string[]; mid: string[]; top: string[]; pins: Record<string, string> };
	teamsFromFile: boolean;
	teams: IKnoxOrgConfigTeam[];
	seatsFromFile: boolean;
	seats: IKnoxOrgConfigSeat[];
	charters: IKnoxOrgConfigCharter[];
	paths: { rolesDir: string; globalRolesDir: string; adrDir: string; stateDir?: string };
}

export interface IKnoxOrgRate {
	k: number;
	n: number;
}

export interface IKnoxOrgScorecard {
	seat: string;
	role: string;
	tickets: number;
	sessions: number;
	firstPass: IKnoxOrgRate;
	redOracle: IKnoxOrgRate;
	reopen: IKnoxOrgRate;
	reverts: number;
	bounces: number;
	tokens: number;
}

export interface IKnoxOrgInsights {
	roadmap?: {
		id: string;
		title: string;
		goal: string;
		start: number;
		end: number;
		budgetTokens?: number;
		spentTokens: number;
		items: { id: string; title: string; milestone: string; epicId?: string; state: string }[];
	};
	scorecards: IKnoxOrgScorecard[];
}

// ---------------------------------------------------------------------------
// Parsing

function rec(value: unknown): Record<string, unknown> {
	return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function str(value: unknown, fallback = ''): string {
	return typeof value === 'string' ? value : fallback;
}

function optStr(value: unknown): string | undefined {
	return typeof value === 'string' && value ? value : undefined;
}

function num(value: unknown, fallback = 0): number {
	return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function optNum(value: unknown): number | undefined {
	return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function strs(value: unknown): string[] {
	return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
}

function rows(value: unknown): Record<string, unknown>[] {
	return Array.isArray(value) ? value.map(rec) : [];
}

export function parseOrgHostSettings(value: unknown): IKnoxOrgHostSettings {
	const r = rec(value);
	const preset = str(r.preset, 'auto');
	return {
		enabled: r.enabled === true,
		preset: (ORG_PRESET_SETTINGS as readonly string[]).includes(preset) ? preset : 'auto',
		gitHosted: r.gitHosted === true,
		recipeReplay: r.recipeReplay === true,
		verifyCommand: str(r.verifyCommand),
	};
}

function headcount(value: unknown, fallback: IKnoxOrgHeadcount): IKnoxOrgHeadcount {
	const r = rec(value);
	return {
		seatsInFlight: num(r.seatsInFlight, fallback.seatsInFlight),
		worktrees: num(r.worktrees, fallback.worktrees),
		background: num(r.background, fallback.background),
	};
}

/** `undefined` when the reply is not a snapshot at all. */
export function parseOrgConfig(value: unknown): IKnoxOrgConfig | undefined {
	const r = rec(value);
	const file = rec(r.file);
	if (typeof file.path !== 'string' || typeof file.hash !== 'string') {
		return undefined;
	}
	const worktree = rec(r.worktree);
	const deps = rec(r.dependencies);
	const models = rec(r.models);
	const paths = rec(r.paths);
	return {
		workspace: optStr(r.workspace),
		problem: optStr(r.problem),
		file: { path: file.path, uri: optStr(file.uri), exists: file.exists === true, hash: file.hash },
		errors: strs(r.errors),
		warnings: strs(r.warnings),
		preset: str(r.preset, 'standard'),
		filePreset: optStr(r.filePreset),
		headcount: headcount(r.headcount, { seatsInFlight: 3, worktrees: 6, background: 2 }),
		headcountCaps: headcount(r.headcountCaps, { seatsInFlight: 8, worktrees: 32, background: 2 }),
		epicTokens: num(r.epicTokens),
		worktree: { setup: optStr(worktree.setup), link: strs(worktree.link), linkDependencies: worktree.linkDependencies !== false, trees: worktree.trees === 'checkpoint' || worktree.trees === 'git' ? worktree.trees : undefined },
		riskyPaths: strs(r.riskyPaths),
		builtinRiskyPaths: strs(r.builtinRiskyPaths),
		dependencies: {
			allowLicenses: strs(deps.allowLicenses),
			denyLicenses: strs(deps.denyLicenses),
			builtinAllow: strs(deps.builtinAllow),
			builtinDeny: strs(deps.builtinDeny),
			auditNpm: deps.auditNpm === true,
			auditCargo: deps.auditCargo === true,
		},
		models: {
			low: strs(models.low),
			mid: strs(models.mid),
			top: strs(models.top),
			pins: Object.fromEntries(Object.entries(rec(models.pins)).filter((e): e is [string, string] => typeof e[1] === 'string')),
		},
		teamsFromFile: r.teamsFromFile === true,
		teams: rows(r.teams).map(team => ({ id: str(team.id), name: str(team.name), lead: optStr(team.lead), owns: strs(team.owns) })),
		seatsFromFile: r.seatsFromFile === true,
		// Rows are edited by index, so a malformed one keeps its place.
		seats: rows(r.seats).map(s => ({
			id: optStr(s.id),
			charter: str(s.charter),
			team: optStr(s.team),
			tier: optStr(s.tier),
			model: optStr(s.model),
			holder: s.holder === 'human' ? 'human' as const : 'agent' as const,
			slaHours: optNum(s.slaHours),
			budgetTokens: optNum(s.budgetTokens),
			onDemand: s.onDemand === true,
			background: s.background === true,
			count: optNum(s.count),
		})),
		charters: rows(r.charters).filter(c => typeof c.name === 'string').map(c => ({
			name: str(c.name),
			description: str(c.description),
			role: str(c.role),
			tier: str(c.tier),
			readonly: c.readonly === true,
			authority: strs(c.authority),
			writeScope: Array.isArray(c.writeScope) ? strs(c.writeScope) : undefined,
			model: optStr(c.model),
			origin: str(c.origin),
			candidate: c.candidate === true,
			uri: str(c.uri),
			seats: strs(c.seats),
		})),
		paths: { rolesDir: str(paths.rolesDir), globalRolesDir: str(paths.globalRolesDir), adrDir: str(paths.adrDir), stateDir: optStr(paths.stateDir) },
	};
}

function parseRate(value: unknown): IKnoxOrgRate {
	const r = rec(value);
	return { k: num(r.k), n: num(r.n) };
}

export function parseOrgInsights(value: unknown): IKnoxOrgInsights {
	const r = rec(value);
	const roadmap = rec(r.roadmap);
	return {
		roadmap: typeof roadmap.id === 'string' ? {
			id: roadmap.id,
			title: str(roadmap.title, roadmap.id),
			goal: str(roadmap.goal),
			start: num(roadmap.start),
			end: num(roadmap.end),
			budgetTokens: optNum(roadmap.budgetTokens),
			spentTokens: num(roadmap.spentTokens),
			items: rows(roadmap.items).map(i => ({ id: str(i.id), title: str(i.title), milestone: str(i.milestone), epicId: optStr(i.epicId), state: str(i.state, 'planned') })),
		} : undefined,
		scorecards: rows(r.scorecards).map(c => ({
			seat: str(c.seat),
			role: str(c.role),
			tickets: num(c.tickets),
			sessions: num(c.sessions),
			firstPass: parseRate(c.firstPass),
			redOracle: parseRate(c.redOracle),
			reopen: parseRate(c.reopen),
			reverts: num(c.reverts),
			bounces: num(c.bounces),
			tokens: num(c.tokens),
		})),
	};
}

// ---------------------------------------------------------------------------
// Small helpers the page renders from

/** Seat ids a row expands to, as core does it (`<id-or-charter>-1..count`). */
export function orgSeatIds(seat: IKnoxOrgConfigSeat): string[] {
	const base = seat.id ?? seat.charter;
	return seat.count === undefined ? [base] : Array.from({ length: seat.count }, (_, i) => `${base}-${i + 1}`);
}

/** Seats that may lead `teamId`: on the team, with a tech-lead charter. */
export function orgLeadCandidates(config: IKnoxOrgConfig, teamId: string): string[] {
	const leads = new Set(config.charters.filter(c => c.role === 'tech-lead').map(c => c.name));
	return config.seats.filter(s => s.team === teamId && leads.has(s.charter)).flatMap(orgSeatIds);
}

/** `2 of 3 (67%)`; a dash with no trials. */
export function formatOrgRate(rate: IKnoxOrgRate): string {
	return rate.n > 0 ? `${rate.k}/${rate.n} (${Math.round(100 * rate.k / rate.n)}%)` : '—';
}

/** Start of an export range, in ms; `all` = no lower bound. */
export function orgAuditFrom(range: string, now: number): number | undefined {
	const days = range === '7' ? 7 : range === '30' ? 30 : undefined;
	return days === undefined ? undefined : now - days * 86_400_000;
}
