/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { readdirSync, readFileSync, statSync } from 'fs';
import { join } from 'path';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../base/test/common/utils.js';

function repoFile(...parts: string[]): string {
	return readFileSync(join(process.cwd(), ...parts), 'utf8');
}

function coreSources(): string {
	const dir = join(process.cwd(), 'extensions/knox/src/core/core');
	const files: string[] = [];
	const walk = (current: string) => {
		for (const name of readdirSync(current).sort()) {
			const path = join(current, name);
			if (statSync(path).isDirectory()) {
				walk(path);
			} else if (name.endsWith('.ts')) {
				files.push(readFileSync(path, 'utf8'));
			}
		}
	};
	walk(dir);
	return files.join('\n');
}

suite('Knox Memory Brain + Soul contract (KN-310–317)', () => {
	ensureNoDisposablesAreLeakedInTestSuite();

	test('KN-310: BrainStore lives at ~/.knoxcoder/memory/brain.sqlite and migrates legacy once', () => {
		const facade = repoFile('extensions/knox/src/core/context/memory/brain/BrainStore.ts');
		assert.ok(facade.includes('from "./store/index.js"'));
		const store = repoFile('extensions/knox/src/core/context/memory/brain/store/index.ts');
		assert.ok(store.includes('export class BrainStore'));
		assert.ok(store.includes('~/.knoxcoder/memory/brain.sqlite'));
		assert.ok(repoFile('extensions/knox/src/core/util/paths.ts').includes('path.join(getMemoryBrainPath(), "brain.sqlite")'));
		const mgr = repoFile('extensions/knox/src/core/context/memory/MemoryManager.ts');
		assert.ok(mgr.includes('migrateLegacyStore'));
		assert.ok(mgr.includes('legacy_memory_migrated'));
	});

	test('KN-311: retrieval fusion is RRF over lexical + ripgrep + graph + tree, candidates 50, θ=0.35', () => {
		const fusion = repoFile('extensions/knox/src/core/context/memory/brain/RetrievalFusion.ts');
		assert.ok(fusion.includes('FTS5 BM25'));
		assert.ok(fusion.includes('trigram'));
		assert.ok(fusion.includes('rrfScore'));
		assert.ok(fusion.includes('searchRipgrepChannel'));
		assert.ok(fusion.includes('searchTreeChannel'));
		assert.ok(fusion.includes('lexical: 1'));
		assert.ok(fusion.includes('ripgrep: 1'));
		// Tree and graph weigh 0.3: being on one of those short lists says less than a BM25 rank.
		assert.ok(fusion.includes('graph: 0.3'));
		assert.ok(fusion.includes('tree: 0.3'));
		assert.ok(fusion.includes('FUSION_CANDIDATE_CUTOFF_DEFAULT = 50'));
		assert.ok(fusion.includes('RETRIEVAL_THRESHOLD_DEFAULT = 0.35'));
		assert.ok(fusion.includes('mergeReservedCandidates'));
		const store = repoFile('extensions/knox/src/core/context/memory/brain/store/state.ts');
		assert.ok(store.includes('retrieval_threshold: 0.35'));
		assert.ok(store.includes('retrieval_top_k: 50'));
		assert.ok(store.includes('fusion_candidate_cutoff: 50'));
		const helpers = repoFile('src/vs/workbench/contrib/knox/common/knoxGuiMemory.ts');
		assert.ok(helpers.includes('MEMORY_RETRIEVAL_THRESHOLD = 0.35'));
		assert.ok(helpers.includes('MEMORY_RETRIEVAL_TOP_K = 50'));
	});

	test('KN-312: M1–M5 theorem lifetimes, power-law forgetting, sleep does not delete', () => {
		const hierarchy = repoFile('extensions/knox/src/core/context/memory/brain/MemoryHierarchy.ts');
		for (const id of ['M1', 'M2', 'M3', 'M4', 'M5']) {
			assert.ok(hierarchy.includes(`"${id}"`), id);
		}
		assert.ok(hierarchy.includes('lifetime: "turn"'));
		assert.ok(hierarchy.includes('lifetime: "call"'));
		assert.ok(hierarchy.includes('lifetime: "session"'));
		assert.ok(hierarchy.includes('lifetime: "stored"'));
		assert.ok(hierarchy.includes('role: "buffer"'));
		assert.ok(hierarchy.includes('in_c_addr: true'));
		const forgetting = repoFile('extensions/knox/src/core/context/memory/brain/Forgetting.ts');
		assert.ok(forgetting.includes('R(t, S) = (1 + F · t / S)^(-c)'));
		assert.ok(forgetting.includes('F = 19/81'));
		assert.ok(forgetting.includes('c = 0.5'));
		const sleep = repoFile('extensions/knox/src/core/context/memory/brain/SleepConsolidation.ts');
		assert.ok(sleep.includes('NREM Phase 1'));
		assert.ok(sleep.includes('REM Phase'));
		assert.ok(sleep.includes('Tombstone is only forget/TTL/privacy'));
		assert.ok(!/DELETE\s+FROM\s+brain_/i.test(sleep));
		const readme = repoFile('extensions/knox/docs/README.md');
		assert.ok(readme.includes('C_use ≤ W') || readme.includes('C_use <= W'));
		assert.ok(readme.includes('W_mem'));
		assert.ok(!readme.includes('hard cap 8000'));
		assert.match(readme, /[Bb]ounded context/);
		assert.match(readme, /[Uu]nbounded/);
		assert.match(readme, /[Mm]easured recall/);
		assert.ok(readme.includes('Rec_W') || readme.includes('ε_Ω') || readme.includes('eps_O'));
		const errors = repoFile('extensions/knox/src/core/context/memory/bench/errors.ts');
		assert.ok(errors.includes('budgetedGoldSet'));
		assert.ok(errors.includes('epsilon_omega'));
		const overview = repoFile('src/vs/workbench/contrib/knox/browser/gui/widget/memory/overview.ts');
		assert.ok(overview.includes('memoryEpsilonOmega'));
		assert.ok(overview.includes('memory-cycle-invariants'));
		assert.ok(repoFile('extensions/knox/src/core/context/memory/bench/runErasureBench.ts').includes('MEM-80'));
		assert.ok(repoFile('extensions/knox/src/core/context/memory/bench/gate.ts').includes('gateRelease'));
	});

	test('KN-317: theorem parameter block v2 defaults (MEM-45); Freshness (MEM-54); Erasure (MEM-73)', () => {
		const store = repoFile('extensions/knox/src/core/context/memory/brain/store/state.ts');
		for (const entry of [
			'stability_max_days: 3650',
			'stability_min_days: 0.1',
			'stability_gain_cap: 10',
			'difficulty_reversion: 0.05',
			'utility_omega: 0.1',
			'explore_rate: 0.05',
			'ablation_rate: 0.02',
			'calibration_min_injections: 200',
			'calibration_fallback_top_k: 20',
			'tokenizer_margin: 0.05',
			'consolidate_active_session_minutes: 30',
			'ripgrep_timeout_ms: 200',
			'minhash_permutations: 128',
		]) {
			assert.ok(store.includes(entry), entry);
		}
		const access = repoFile('extensions/knox/src/core/context/memory/brain/memoryConfigAccess.ts');
		assert.ok(access.includes('REFIT_KEYS'));
		assert.ok(access.includes('export function wMemFloor'));
		const contract = repoFile('extensions/knox/docs/knox-memory-checkpoint.md');
		assert.ok(contract.includes('Revision notes 16'));
		const invariants = repoFile('extensions/knox/src/core/context/memory/brain/invariants.ts');
		assert.ok(invariants.includes('export async function checkFreshness'));
		assert.ok(invariants.includes('checkFreshness({ db, audit: options.audit })'));
		assert.ok(invariants.includes('export async function checkErasure'));
		assert.ok(invariants.includes('checkErasure({ db, audit: options.audit })'));
		const sleep = repoFile('extensions/knox/src/core/context/memory/brain/SleepConsolidation.ts');
		assert.ok(sleep.includes('dedup,reconcile,tree,index,archive,refit'));
		assert.ok(sleep.includes('Tombstone is only forget/TTL/privacy'));
		const idle = repoFile('extensions/knox/src/core/context/memory/brain/idleSleep.ts');
		assert.ok(idle.includes('MEM-74'));
		const tiers = repoFile('extensions/knox/src/core/context/memory/brain/Tiers.ts');
		assert.ok(tiers.includes('inActiveSession'));
		const frozen = repoFile('extensions/knox/src/core/context/memory/brain/store/frozenSegment.ts');
		assert.ok(frozen.includes('brain_semantic_fts_frozen'));
		const provenance = repoFile('extensions/knox/src/core/context/memory/brain/provenance.ts');
		assert.ok(provenance.includes('user: 1.0'));
		assert.ok(provenance.includes('export function canSupersede'));
		const router = repoFile('extensions/knox/src/core/context/memory/brain/TaskRouter.ts');
		assert.ok(router.includes('DELTA_EASY_MAX = 0.3'));
		assert.ok(router.includes('DELTA_HARD_MIN = 0.7'));
		assert.ok(router.includes('export function detectTaskType'));
		assert.ok(router.includes('export function fitWindowForCall'));
		const windowSrc = repoFile('extensions/knox/src/core/context/memory/brain/window.ts');
		assert.ok(windowSrc.includes('export function countMemoryTokens'));
	});

	test('KN-313: MemoryPipeline pre_turn / post_turn injects fenced context, fail-open', () => {
		const pipeline = repoFile('extensions/knox/src/core/context/memory/brain/MemoryPipeline.ts');
		assert.ok(pipeline.includes('pre_turn') || repoFile('extensions/knox/src/core/context/memory/brain/memory-pipeline.test.ts').includes('pre_turn'));
		assert.ok(pipeline.includes('.catch(() => {})'));
		assert.ok(repoFile('extensions/knox/src/core/context/memory/brain/ContextBuilder.ts').includes('<memory-context>'));
		assert.ok(repoFile('extensions/knox/src/core/llm/compileChatMessages.test.ts').includes('## Relevant Memory Context'));
	});

	test('KN-314: native panel brain/* handlers are on Core', () => {
		const core = coreSources();
		for (const name of [
			'brain/dashboard',
			'brain/searchMemories',
			'brain/pinMemory',
			'brain/deleteMemory',
			'brain/exploreGraph',
			'brain/getConfig',
			'brain/export',
			'brain/import',
			'brain/heal',
			'brain/listSessions',
		]) {
			assert.ok(core.includes(`on("${name}"`), name);
		}
	});

	test('KN-315: soul events bind session.id across tools, oracles, and restore', () => {
		const types = repoFile('extensions/knox/src/core/context/soul/types.ts');
		for (const kind of ['tool_denied', 'compaction', 'build:fail', 'qemu:panic', 'bisect:step', 'restore', 'user_correction']) {
			assert.ok(types.includes(`"${kind}"`), kind);
		}
		assert.ok(types.includes('sessionId: string'));
		assert.ok(coreSources().includes('on("brain/recordSoulEvent"'));
	});

	test('KN-316: restore can rewind files only or files+memory, and create pins a brain snapshot', () => {
		assert.ok(repoFile('extensions/knox/src/host/checkpoints/notifyRestore.ts').includes('rewindMemory'));
		assert.ok(repoFile('extensions/knox/src/core/context/soul/recordSoulEvent.ts').includes('rewindMemoryForWorkspaceCheckpoint'));
		assert.ok(repoFile('extensions/knox/src/core/context/soul/recordSoulEvent.ts').includes('pinMemoryForWorkspaceCheckpoint'));
		assert.ok(repoFile('extensions/knox/src/core/context/soul/recordSoulEvent.ts').includes('findNearestCheckpointBefore'));
		assert.ok(repoFile('extensions/knox/src/host/checkpoints/manager/create.ts').includes('pinMemoryForWorkspaceCheckpoint'));
		assert.ok(repoFile('extensions/knox/src/core/context/soul/extractToolFiles.ts').includes('Do not assume later edits still exist'));
		const pairing = repoFile('extensions/knox/docs/knox-memory-checkpoint.md');
		assert.ok(pairing.includes('workspace_checkpoint_id'));
		assert.ok(pairing.includes('C_addr'));
		assert.ok(pairing.includes('builtin_workspace_checkpoint'));
	});

	test('KN-317: sanitizer strips credentials, injection, invisible Unicode; recall is fenced', () => {
		const sanitizer = repoFile('extensions/knox/src/core/context/memory/brain/InputSanitizer.ts');
		assert.ok(sanitizer.includes('credential_leak'));
		assert.ok(sanitizer.includes('prompt_injection'));
		assert.ok(sanitizer.includes('invisible_unicode'));
		assert.ok(repoFile('extensions/knox/src/core/context/memory/brain/ContextBuilder.ts').includes('<memory-context>'));
	});
});
