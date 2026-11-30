/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * Department view model (ORG-040 to ORG-048).
 *
 * Mirrors `extensions/knox/src/core/protocol/org.ts` (the contract test keeps the two in step) and holds the pure
 * helpers the widget renders from: parsing, swimlanes, budget bars, and screen-reader labels. Nothing here decides
 * a workflow move: the CEO actions the view offers come from core (`ceoTransitions`), which runs the guards.
 */

export const ORG_TAB_IDS = ['board', 'chart', 'inbox', 'ledger'] as const;
export type KnoxOrgTabId = typeof ORG_TAB_IDS[number];

export function isOrgTabId(value: unknown): value is KnoxOrgTabId {
	return typeof value === 'string' && (ORG_TAB_IDS as readonly string[]).includes(value);
}

/** Same order as core `ORG_BOARD_COLUMNS`. */
export const ORG_BOARD_COLUMNS = ['triaged', 'needs_design', 'ready', 'in_progress', 'in_review', 'approved', 'queued', 'landed', 'done'] as const;
export type KnoxOrgColumn = typeof ORG_BOARD_COLUMNS[number];

export const ORG_PRIORITIES = ['P0', 'P1', 'P2', 'P3'] as const;

export type KnoxOrgOracle = 'pass' | 'fail' | 'unverified' | 'none';

export interface IKnoxOrgBudget {
	usedTokens: number;
	allowanceTokens?: number;
	costUsd?: number;
}

export interface IKnoxOrgCard {
	id: string;
	title: string;
	type: string;
	state: string;
	column: KnoxOrgColumn;
	priority: string;
	risk: string;
	estimate?: number;
	assignee?: string;
	team?: string;
	epicId?: string;
	budget: IKnoxOrgBudget;
	oracle: KnoxOrgOracle;
	acMet: number;
	acTotal: number;
	flag?: 'blocked' | 'escalated' | 'changes_requested';
	updatedAt: number;
}

export interface IKnoxOrgSeat {
	id: string;
	role: string;
	team?: string;
	tier: string;
	holder: 'agent' | 'human';
	status: 'idle' | 'working' | 'waiting' | 'parked';
	ticketId?: string;
	model?: string;
	onDemand: boolean;
	background: boolean;
}

export interface IKnoxOrgTeam {
	id: string;
	name: string;
	lead?: string;
}

export interface IKnoxOrgEpic {
	id: string;
	title: string;
	state: string;
	budget: IKnoxOrgBudget;
	tickets: number;
	done: number;
}

export interface IKnoxOrgInboxItem {
	id: string;
	kind: 'decision' | 'rfc' | 'budget' | 'acceptance' | 'review';
	title: string;
	from: string;
	options?: { id: string; label: string; consequence?: string }[];
	recommendation?: string;
	blocking: string[];
	deadline?: number;
	createdAt: number;
	/** ORG-145 (`review`): the seat a person holds and the head they review. */
	seat?: string;
	changeRequestId?: string;
	diffHash?: string;
}

export interface IKnoxOrgBoard {
	enabled: boolean;
	ok: boolean;
	error?: string;
	preset?: string;
	warnings: string[];
	paused: boolean;
	columns: KnoxOrgColumn[];
	teams: IKnoxOrgTeam[];
	cards: IKnoxOrgCard[];
	seats: IKnoxOrgSeat[];
	epics: IKnoxOrgEpic[];
	inbox: IKnoxOrgInboxItem[];
	seq: number;
}

export interface IKnoxOrgTimelineEntry {
	seq: number;
	at: number;
	actor: string;
	kind: string;
	id: string;
	op: string;
	reason?: string;
}

export interface IKnoxOrgLedgerRow {
	id: string;
	seat: string;
	ticketId?: string;
	epicId?: string;
	model: string;
	tokensIn: number;
	tokensOut: number;
	costUsd?: number;
	wallMs: number;
	steps: number;
	oracle?: string;
	at: number;
}

export interface IKnoxOrgTicketDetail {
	kind: 'ticket';
	ticket: {
		id: string;
		title: string;
		type: string;
		state: string;
		priority: string;
		risk: string;
		estimate?: number;
		assignee?: string;
		reporter: string;
		epicId?: string;
		description: string;
		scope: string[];
		deps: string[];
		blockedBy?: string[];
		acceptance: { id: string; text: string; met: boolean; evidence?: string }[];
		createdAt: number;
		updatedAt: number;
	};
	ceoTransitions: string[];
	timeline: IKnoxOrgTimelineEntry[];
	changeRequest?: {
		id: string;
		author: string;
		branch: string;
		state: string;
		headDiffHash: string;
		diffstat: Record<string, { added: number; removed: number }>;
		oracles: { kind: string; passed: boolean; command?: string }[];
		patch?: string;
		patchTruncated?: boolean;
	};
	reviews: { id: string; reviewer: string; verdict: string; current: boolean; findings: { file: string; line?: number; severity: string; message: string }[]; createdAt: number }[];
	testReports: { id: string; seat: string; current: boolean; runs: { command: string; passed: boolean; durationMs?: number }[]; newTests: string[]; createdAt: number }[];
	ledger: IKnoxOrgLedgerRow[];
	handoffs: { id: string; from: string; to?: string; reason: string; nextStep: string; createdAt: number }[];
	/** ORG-194: kept rounds and the landing. */
	history?: IKnoxOrgTicketHistory;
	memos: { id: string; from: string; subject: string; body: string; createdAt: number }[];
}

export interface IKnoxOrgTicketHistory {
	rounds: { n: number; at: number; seat: string; files: number; passed?: boolean; attempt?: number; reviews: string[] }[];
	landing?: { changeRequestId: string; checkpointId: string; at: number; status: string; reason?: string; cited: number; learned: number; recipe?: string };
}

/** The diff between two rounds that is on screen (0 = the base). */
export interface IKnoxOrgTicketDiff {
	ticketId: string;
	from: number;
	to: number;
	diff?: string;
	truncated?: boolean;
	error?: string;
}

function parseHistory(value: unknown): IKnoxOrgTicketHistory | undefined {
	const r = rec(value);
	if (!r) {
		return undefined;
	}
	const landing = rec(r.landing);
	return {
		rounds: arr(r.rounds).flatMap(x => {
			const o = rec(x);
			return o && typeof o.n === 'number' ? [{ n: o.n, at: num(o.at), seat: str(o.seat), files: num(o.files), passed: typeof o.passed === 'boolean' ? o.passed : undefined, attempt: optNum(o.attempt), reviews: strs(o.reviews) }] : [];
		}),
		landing: landing ? { changeRequestId: str(landing.changeRequestId), checkpointId: str(landing.checkpointId), at: num(landing.at), status: str(landing.status, 'live'), reason: typeof landing.reason === 'string' ? landing.reason : undefined, cited: num(landing.cited), learned: num(landing.learned), recipe: typeof landing.recipe === 'string' ? landing.recipe : undefined } : undefined,
	};
}

export interface IKnoxOrgGenericDetail {
	kind: 'artifact';
	artifactKind: string;
	id: string;
	row: unknown;
	timeline: IKnoxOrgTimelineEntry[];
}

export type IKnoxOrgDetail = IKnoxOrgTicketDetail | IKnoxOrgGenericDetail;

export interface IKnoxOrgLedgerGroup {
	key: string;
	tokensIn: number;
	tokensOut: number;
	costUsd?: number;
	wallMs: number;
	steps: number;
	sessions: number;
	redOracles: number;
}

export interface IKnoxOrgLedger {
	total: IKnoxOrgLedgerGroup;
	byEpic: IKnoxOrgLedgerGroup[];
	bySeat: IKnoxOrgLedgerGroup[];
	byModel: IKnoxOrgLedgerGroup[];
	recent: IKnoxOrgLedgerRow[];
}

/** Same union as core `OrgCeoAction`. */
export type KnoxOrgCeoAction =
	| { action: 'answerDecision'; id: string; optionId?: string; text?: string }
	| { action: 'accept'; ticketId: string }
	| { action: 'reprioritise'; ticketId: string; priority: 'P0' | 'P1' | 'P2' | 'P3' }
	| { action: 'pause'; epicId?: string }
	| { action: 'resume'; epicId?: string }
	| { action: 'continue' }
	| { action: 'cancel'; ticketId: string; reason?: string }
	| { action: 'transition'; ticketId: string; to: string; reason?: string }
	| { action: 'comment'; id: string; body: string }
	| { action: 'approveRfc'; id: string }
	| { action: 'rejectRfc'; id: string }
	| { action: 'standDown'; confirm: boolean }
	| { action: 'undoEpic'; epicId: string; confirm: boolean }
	| { action: 'submitReview'; seat: string; changeRequestId: string; diffHash: string; verdict: 'approve' | 'request_changes' | 'comment'; summary?: string };

/** Host messages the view uses (contract test: each is a core handler and a pass-through). */
export const ORG_REQUEST_MESSAGES = ['org/board', 'org/artifact', 'org/ledger', 'org/action', 'org/run', 'org/config', 'org/configSet', 'org/charterCustomize', 'org/insights', 'org/auditExport', 'org/ticketDiff'] as const;
export const ORG_PUSH_MESSAGE = 'org/update';

// ---------------------------------------------------------------------------
// Parsing (defensive: a bad row must not take the view down)

function rec(value: unknown): Record<string, unknown> | undefined {
	return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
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

function arr(value: unknown): unknown[] {
	return Array.isArray(value) ? value : [];
}

function strs(value: unknown): string[] {
	return arr(value).filter((v): v is string => typeof v === 'string');
}

function parseBudget(value: unknown): IKnoxOrgBudget {
	const r = rec(value);
	return { usedTokens: num(r?.usedTokens), allowanceTokens: optNum(r?.allowanceTokens), costUsd: optNum(r?.costUsd) };
}

function isColumn(value: unknown): value is KnoxOrgColumn {
	return typeof value === 'string' && (ORG_BOARD_COLUMNS as readonly string[]).includes(value);
}

const ORACLES: readonly KnoxOrgOracle[] = ['pass', 'fail', 'unverified', 'none'];
const SEAT_STATUSES = ['idle', 'working', 'waiting', 'parked'] as const;
const INBOX_KINDS = ['decision', 'rfc', 'budget', 'acceptance', 'review'] as const;
const FLAGS = ['blocked', 'escalated', 'changes_requested'] as const;

export function emptyOrgBoard(enabled = false, error?: string): IKnoxOrgBoard {
	return { enabled, ok: false, error, warnings: [], paused: false, columns: [...ORG_BOARD_COLUMNS], teams: [], cards: [], seats: [], epics: [], inbox: [], seq: 0 };
}

export function parseOrgBoard(value: unknown): IKnoxOrgBoard {
	const r = rec(value);
	if (!r) {
		return emptyOrgBoard(false);
	}
	const cards: IKnoxOrgCard[] = [];
	for (const raw of arr(r.cards)) {
		const c = rec(raw);
		if (!c || typeof c.id !== 'string' || !isColumn(c.column)) {
			continue;
		}
		cards.push({
			id: c.id,
			title: str(c.title, c.id),
			type: str(c.type),
			state: str(c.state),
			column: c.column,
			priority: str(c.priority, 'P2'),
			risk: str(c.risk, 'L1'),
			estimate: optNum(c.estimate),
			assignee: optStr(c.assignee),
			team: optStr(c.team),
			epicId: optStr(c.epicId),
			budget: parseBudget(c.budget),
			oracle: ORACLES.includes(c.oracle as KnoxOrgOracle) ? c.oracle as KnoxOrgOracle : 'none',
			acMet: num(c.acMet),
			acTotal: num(c.acTotal),
			flag: (FLAGS as readonly unknown[]).includes(c.flag) ? c.flag as IKnoxOrgCard['flag'] : undefined,
			updatedAt: num(c.updatedAt),
		});
	}
	const seats: IKnoxOrgSeat[] = [];
	for (const raw of arr(r.seats)) {
		const s = rec(raw);
		if (!s || typeof s.id !== 'string') {
			continue;
		}
		seats.push({
			id: s.id,
			role: str(s.role),
			team: optStr(s.team),
			tier: str(s.tier, 'mid'),
			holder: s.holder === 'human' ? 'human' : 'agent',
			status: (SEAT_STATUSES as readonly unknown[]).includes(s.status) ? s.status as IKnoxOrgSeat['status'] : 'idle',
			ticketId: optStr(s.ticketId),
			model: optStr(s.model),
			onDemand: s.onDemand === true,
			background: s.background === true,
		});
	}
	const inbox: IKnoxOrgInboxItem[] = [];
	for (const raw of arr(r.inbox)) {
		const i = rec(raw);
		if (!i || typeof i.id !== 'string' || !(INBOX_KINDS as readonly unknown[]).includes(i.kind)) {
			continue;
		}
		inbox.push({
			id: i.id,
			kind: i.kind as IKnoxOrgInboxItem['kind'],
			title: str(i.title, i.id),
			from: str(i.from),
			options: Array.isArray(i.options)
				? arr(i.options).map(rec).filter((o): o is Record<string, unknown> => Boolean(o && typeof o.id === 'string')).map(o => ({ id: o.id as string, label: str(o.label, o.id as string), consequence: optStr(o.consequence) }))
				: undefined,
			recommendation: optStr(i.recommendation),
			blocking: strs(i.blocking),
			deadline: optNum(i.deadline),
			createdAt: num(i.createdAt),
			seat: optStr(i.seat),
			changeRequestId: optStr(i.changeRequestId),
			diffHash: optStr(i.diffHash),
		});
	}
	return {
		enabled: r.enabled === true,
		ok: r.ok === true,
		error: optStr(r.error),
		preset: optStr(r.preset),
		warnings: strs(r.warnings),
		paused: r.paused === true,
		columns: arr(r.columns).filter(isColumn).length ? arr(r.columns).filter(isColumn) : [...ORG_BOARD_COLUMNS],
		teams: arr(r.teams).map(rec).filter((t): t is Record<string, unknown> => Boolean(t && typeof t.id === 'string')).map(t => ({ id: t.id as string, name: str(t.name, t.id as string), lead: optStr(t.lead) })),
		cards,
		seats,
		epics: arr(r.epics).map(rec).filter((e): e is Record<string, unknown> => Boolean(e && typeof e.id === 'string')).map(e => ({
			id: e.id as string,
			title: str(e.title, e.id as string),
			state: str(e.state),
			budget: parseBudget(e.budget),
			tickets: num(e.tickets),
			done: num(e.done),
		})),
		inbox,
		seq: num(r.seq),
	};
}

export function parseOrgDetail(value: unknown): IKnoxOrgDetail | undefined {
	const r = rec(value);
	if (!r) {
		return undefined;
	}
	if (r.kind === 'ticket' && rec(r.ticket) && typeof rec(r.ticket)!.id === 'string') {
		const d = r as unknown as IKnoxOrgTicketDetail;
		return {
			...d,
			ceoTransitions: strs(r.ceoTransitions),
			timeline: arr(r.timeline) as IKnoxOrgTimelineEntry[],
			reviews: arr(r.reviews) as IKnoxOrgTicketDetail['reviews'],
			testReports: arr(r.testReports) as IKnoxOrgTicketDetail['testReports'],
			ledger: arr(r.ledger) as IKnoxOrgLedgerRow[],
			handoffs: arr(r.handoffs) as IKnoxOrgTicketDetail['handoffs'],
			memos: arr(r.memos) as IKnoxOrgTicketDetail['memos'],
			history: parseHistory(r.history),
			ticket: { ...d.ticket, acceptance: arr(d.ticket.acceptance) as IKnoxOrgTicketDetail['ticket']['acceptance'], scope: strs(d.ticket.scope), deps: strs(d.ticket.deps) },
		};
	}
	if (r.kind === 'artifact' && typeof r.id === 'string') {
		return { kind: 'artifact', artifactKind: str(r.artifactKind), id: r.id, row: r.row, timeline: arr(r.timeline) as IKnoxOrgTimelineEntry[] };
	}
	return undefined;
}

function parseGroup(value: unknown, key = ''): IKnoxOrgLedgerGroup {
	const g = rec(value);
	return {
		key: str(g?.key, key),
		tokensIn: num(g?.tokensIn),
		tokensOut: num(g?.tokensOut),
		costUsd: optNum(g?.costUsd),
		wallMs: num(g?.wallMs),
		steps: num(g?.steps),
		sessions: num(g?.sessions),
		redOracles: num(g?.redOracles),
	};
}

export function parseOrgLedger(value: unknown): IKnoxOrgLedger {
	const r = rec(value);
	return {
		total: parseGroup(r?.total, 'total'),
		byEpic: arr(r?.byEpic).map(g => parseGroup(g)),
		bySeat: arr(r?.bySeat).map(g => parseGroup(g)),
		byModel: arr(r?.byModel).map(g => parseGroup(g)),
		recent: arr(r?.recent).filter(x => rec(x) && typeof rec(x)!.id === 'string') as IKnoxOrgLedgerRow[],
	};
}

// ---------------------------------------------------------------------------
// View helpers

export interface IKnoxOrgLane {
	/** Team id, or '' for cards with no team. */
	team: string;
	name: string;
	columns: Record<KnoxOrgColumn, IKnoxOrgCard[]>;
	count: number;
}

function emptyColumns(): Record<KnoxOrgColumn, IKnoxOrgCard[]> {
	return Object.fromEntries(ORG_BOARD_COLUMNS.map(c => [c, [] as IKnoxOrgCard[]])) as unknown as Record<KnoxOrgColumn, IKnoxOrgCard[]>;
}

/**
 * Swimlanes by team, in org.yaml team order, then the no-team lane. Empty lanes are dropped unless the board is
 * empty (one lane keeps the columns visible). `filterEpic` limits the board to one epic.
 */
export function orgSwimlanes(board: IKnoxOrgBoard, filterEpic?: string): IKnoxOrgLane[] {
	const lanes = new Map<string, IKnoxOrgLane>();
	for (const team of board.teams) {
		lanes.set(team.id, { team: team.id, name: team.name, columns: emptyColumns(), count: 0 });
	}
	const none: IKnoxOrgLane = { team: '', name: '', columns: emptyColumns(), count: 0 };
	for (const card of board.cards) {
		if (filterEpic && card.epicId !== filterEpic) {
			continue;
		}
		const lane = (card.team && lanes.get(card.team)) || none;
		lane.columns[card.column].push(card);
		lane.count++;
	}
	const out = [...lanes.values(), none].filter(l => l.count > 0);
	return out.length ? out : [none];
}

/** 0 to 100 when an allowance is set; undefined otherwise (the bar then shows spend only). */
export function orgBudgetPercent(budget: IKnoxOrgBudget): number | undefined {
	if (!budget.allowanceTokens || budget.allowanceTokens <= 0) {
		return undefined;
	}
	return Math.max(0, Math.min(100, Math.round((budget.usedTokens / budget.allowanceTokens) * 100)));
}

/** Section 2.7: 80% writes a handoff, 100% parks. The bar colours the same thresholds. */
export function orgBudgetLevel(budget: IKnoxOrgBudget): 'ok' | 'warn' | 'over' | 'none' {
	const pct = orgBudgetPercent(budget);
	if (pct === undefined) {
		return 'none';
	}
	return pct >= 100 ? 'over' : pct >= 80 ? 'warn' : 'ok';
}

export function formatOrgTokens(n: number): string {
	if (n >= 1_000_000) {
		return `${(n / 1_000_000).toFixed(1)}M`;
	}
	if (n >= 10_000) {
		return `${Math.round(n / 1_000)}k`;
	}
	if (n >= 1_000) {
		return `${(n / 1_000).toFixed(1)}k`;
	}
	return String(Math.round(n));
}

export function formatOrgCost(usd: number | undefined): string {
	if (usd === undefined) {
		return '';
	}
	return usd < 0.01 && usd > 0 ? '<$0.01' : `$${usd.toFixed(2)}`;
}

export function formatOrgDuration(ms: number): string {
	const s = Math.round(ms / 1_000);
	if (s < 60) {
		return `${s}s`;
	}
	const m = Math.floor(s / 60);
	return m < 60 ? `${m}m ${s % 60}s` : `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** Items the CEO must act on: the badge count on the Knox activity icon (ORG-043). */
export function orgInboxCount(board: IKnoxOrgBoard | undefined): number {
	return board?.enabled ? board.inbox.length : 0;
}

type Translate = (key: string, vars?: Record<string, string | number>) => string;

/** K-102: every card announces id, title, state, priority, risk, assignee, oracle, criteria, and budget. */
export function orgCardAriaLabel(card: IKnoxOrgCard, t: Translate): string {
	const parts = [
		`${card.id}: ${card.title}`,
		t(`orgState_${card.state}`),
		card.priority,
		t('orgRiskLevel', { level: card.risk }),
		card.assignee ? t('orgAssignedTo', { seat: card.assignee }) : t('orgUnassigned'),
		t(`orgOracle_${card.oracle}`),
		t('orgCriteriaMet', { met: card.acMet, total: card.acTotal }),
	];
	const pct = orgBudgetPercent(card.budget);
	parts.push(pct === undefined ? t('orgBudgetSpent', { tokens: formatOrgTokens(card.budget.usedTokens) }) : t('orgBudgetUsed', { percent: pct }));
	if (card.flag) {
		parts.push(t(`orgState_${card.flag}`));
	}
	return parts.join(', ');
}

export function orgSeatAriaLabel(seat: IKnoxOrgSeat, t: Translate): string {
	return [
		seat.id,
		t(`orgRole_${seat.role}`),
		t(`orgSeatStatus_${seat.status}`),
		t('orgTier', { tier: seat.tier }),
		seat.ticketId ? t('orgWorkingOn', { id: seat.ticketId }) : '',
		seat.holder === 'human' ? t('orgHumanSeat') : '',
	].filter(Boolean).join(', ');
}

/** Ticket ids (`KX-12`) in a chat reply, in order, unique. HoE replies link them (ORG-045). */
export function orgTicketIdsIn(text: string): string[] {
	return [...new Set(text.match(/\bKX-[1-9]\d{0,8}\b/g) ?? [])];
}

export interface IKnoxOrgPatchLine {
	kind: 'add' | 'del' | 'ctx' | 'hunk' | 'meta';
	text: string;
}

export interface IKnoxOrgPatchFile {
	path: string;
	additions: number;
	deletions: number;
	lines: IKnoxOrgPatchLine[];
}

/** Split a git unified patch (`diff --git a/… b/…`) into files for the change request view (ORG-044). */
export function splitOrgPatch(patch: string): IKnoxOrgPatchFile[] {
	const files: IKnoxOrgPatchFile[] = [];
	let current: IKnoxOrgPatchFile | undefined;
	for (const line of patch.replace(/\r\n/g, '\n').split('\n')) {
		const head = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
		if (head) {
			current = { path: head[2], additions: 0, deletions: 0, lines: [] };
			files.push(current);
			continue;
		}
		if (!current) {
			continue;
		}
		if (line.startsWith('@@')) {
			current.lines.push({ kind: 'hunk', text: line });
		} else if (line.startsWith('+++') || line.startsWith('---') || /^(index|new file|deleted file|similarity|rename|old mode|new mode|Binary files)\b/.test(line)) {
			current.lines.push({ kind: 'meta', text: line });
		} else if (line.startsWith('+')) {
			current.additions++;
			current.lines.push({ kind: 'add', text: line });
		} else if (line.startsWith('-')) {
			current.deletions++;
			current.lines.push({ kind: 'del', text: line });
		} else if (line.length) {
			current.lines.push({ kind: 'ctx', text: line });
		}
	}
	return files;
}
