// What draft-release.ts and complete-release.ts ask GitHub with its command line program.
export const repository = 'knoxchat/knoxcoder';
export const repo = ['--repo', repository];

export async function gh(...args: string[]) {
	const { exitCode, stdout, stderr } = await Bun.$`gh ${args}`.quiet().nothrow();
	return { ok: exitCode === 0, text: stdout.toString(), error: stderr.toString().trim() };
}

export async function must(...args: string[]) {
	const answer = await gh(...args);
	if (!answer.ok) {
		throw new Error(`gh ${args.slice(0, 3).join(' ')} failed: ${answer.error}`);
	}
	return answer.text;
}

/** The commit of `tag` on GitHub, when it was pushed before the packages were built. */
export async function taggedCommit(tag: string): Promise<string | undefined> {
	const answer = await gh('api', `repos/${repository}/commits/refs/tags/${tag}`, '--jq', '.sha');
	if (!answer.ok && !answer.error.includes('No commit found')) {
		throw new Error(`gh api failed: ${answer.error}`);
	}
	return answer.ok ? answer.text.trim() : undefined;
}
