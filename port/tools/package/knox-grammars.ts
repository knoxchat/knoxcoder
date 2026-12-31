// The tree-sitter grammars of Knox, which reads code with them (native/knox/knox_agent/src/ast.rs), and their licenses:
// native/knox/grammars/tree-sitter-<language>.wasm and .LICENSE. Run it to download the ones that are missing from npm:
// bun port/tools/package/knox-grammars.ts
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export interface GrammarPackage {
	name: string;
	version: string;
	languages: string[];
	/** Of the package's archive. Without one the grammar is in the repository: its package holds no WASM file. */
	sha512?: string;
}

export const grammarPackages: GrammarPackage[] = [
	{ name: 'tree-sitter-bash', version: '0.25.1', languages: ['bash'], sha512: '7hMytuYIMoXOq24yRulgIxthE9YmggZIOHCyPTTuJcu6EU54tYD+4G39cUb28kxC6jMf/AbPfWGLQtgPTdh3xw==' },
	{ name: 'tree-sitter-c', version: '0.24.1', languages: ['c'], sha512: 'lkYwWN3SRecpvaeqmFKkuPNR3ZbtnvHU+4XAEEkJdrp3JfSp2pBrhXOtvfsENUneye76g889Y0ddF2DM0gEDpA==' },
	{ name: 'tree-sitter-c-sharp', version: '0.24.0', languages: ['c_sharp'], sha512: 'M7VLq8mZEmPz3HNyocw484Pdai/DdSycrSlFrLqzjmhUPqhph3VellWbtx9mWcyTXgHWpNQzymFDrLt8IIna5w==' },
	{ name: 'tree-sitter-cpp', version: '0.23.4', languages: ['cpp'], sha512: 'qR5qUDyhZ5jJ6V8/umiBxokRbe89bCGmcq/dk94wI4kN86qfdV8k0GHIUEKaqWgcu42wKal5E97LKpLeVW8sKw==' },
	{ name: 'tree-sitter-css', version: '0.25.0', languages: ['css'], sha512: 'FRc9R8ePrwJiUhZsuZ/wcFQ3K8Z+9yCgDrrUjuYswGWlN89UvcB9vslTUGZElQWGwhS8sUw3/r2n4lpb2sxT4Q==' },
	{ name: 'tree-sitter-elisp', version: '1.7.2', languages: ['elisp'] },
	{ name: 'tree-sitter-elixir', version: '0.3.5', languages: ['elixir'], sha512: 'xozQMvYK0aSolcQZAx2d84Xe/YMWFuRPYFlLVxO01bM2GITh5jyiIp0TqPCQa8754UzRAI7A83hZmfiYub5TZQ==' },
	{ name: '@elm-tooling/tree-sitter-elm', version: '5.9.4', languages: ['elm'] },
	{ name: 'tree-sitter-embedded-template', version: '0.25.0', languages: ['embedded_template'], sha512: 'DLWFFWito68hgjMC3kDaqDpcHRGr+ZC2cz4pFR/XeWilq9C0dLawsxi+pK6qRM/ICZw6YNmf5w28y0tpcfbNsA==' },
	{ name: 'tree-sitter-go', version: '0.25.0', languages: ['go'], sha512: 'APBc/Dq3xz/e35Xpkhb1blu5UgW+2E3RyGWawZSCNcbGwa7jhSQPS8KsUupuzBla8PCo8+lz9W/JDJjmfRa2tw==' },
	{ name: 'tree-sitter-html', version: '0.23.2', languages: ['html'], sha512: 'TN+l+7cCeLx9db/1RhRSqMAZO/266Oh2BHb8J8hMSSFLuzYvFTYP/UnD3S0mny5awzw05KzFNgu2vnwzN9wVJg==' },
	{ name: 'tree-sitter-java', version: '0.23.5', languages: ['java'], sha512: 'Yju7oQ0Xx7GcUT01mUglPP+bYfvqjNCGdxqigTnew9nLGoII42PNVP3bHrYeMxswiCRM0yubWmN5qk+zsg0zMA==' },
	{ name: 'tree-sitter-javascript', version: '0.25.0', languages: ['javascript'], sha512: '1fCbmzAskZkxcZzN41sFZ2br2iqTYP3tKls1b/HKGNPQUVOpsUxpmGxdN/wMqAk3jYZnYBR1dd/y/0avMeU7dw==' },
	{ name: 'tree-sitter-json', version: '0.24.8', languages: ['json'], sha512: 'Tc9ZZYwHyWZ3Tt1VEw7Pa2scu1YO7/d2BCBbKTx5hXwig3UfdQjsOPkPyLpDJOn/m1UBEWYAtSdGAwCSyagBqQ==' },
	{ name: '@tree-sitter-grammars/tree-sitter-lua', version: '0.4.1', languages: ['lua'], sha512: 'EwagFaU6ZveVk18/Y8qUhZkkiBKnQ7dSCHbm//TUroLVKy3i1rOYGy/cNHtSkAb1eDvS1HhCLybH2S541Cya/g==' },
	{ name: 'tree-sitter-ocaml', version: '0.24.2', languages: ['ocaml'], sha512: 'H0RAeCepIyXyTPCQra6yMd7Bn5ZBYkIaddzdLNwVZpM9mCe2e8av+3O6Ojl7Z8YHrV/kYsfHvI2y+Hh7qzcYQQ==' },
	{ name: 'tree-sitter-php', version: '0.24.2', languages: ['php'], sha512: 'zwgAePc/HozNaWOOfwRAA+3p8yhuehRw8Fb7vn5qd2XjiIc93uJPryDTMYTSjBRjVIUg/KY6pM3rRzs8dSwKfw==' },
	{ name: 'tree-sitter-python', version: '0.25.0', languages: ['python'], sha512: 'eCmJx6zQa35GxaCtQD+wXHOhYqBxEL+bp71W/s3fcDMu06MrtzkVXR437dRrCrbrDbyLuUDJpAgycs7ncngLXw==' },
	{ name: 'tree-sitter-ql', version: '1.0.0', languages: ['ql'] },
	{ name: 'tree-sitter-ruby', version: '0.23.1', languages: ['ruby'], sha512: 'd9/RXgWjR6HanN7wTYhS5bpBQLz1VkH048Vm3CodPGyJVnamXMGb8oEhDypVCBq4QnHui9sTXuJBBP3WtCw5RA==' },
	{ name: 'tree-sitter-rust', version: '0.24.0', languages: ['rust'], sha512: 'NWemUDf629Tfc90Y0Z55zuwPCAHkLxWnMf2RznYu4iBkkrQl2o/CHGB7Cr52TyN5F1DAx8FmUnDtCy9iUkXZEQ==' },
	{ name: 'tree-sitter-solidity', version: '1.2.13', languages: ['solidity'], sha512: 'nO2AbcAuz2Qba8JnPNe/3FVjRRvGY3ApxSJ8UPIzfynJm4PYCMbBoXxxbprvMgjCbGYR/ZrHGIPKzXV7zBa+lQ==' },
	{ name: 'tree-sitter-systemrdl', version: '0.8.0', languages: ['systemrdl'] },
	{ name: '@tree-sitter-grammars/tree-sitter-toml', version: '0.7.0', languages: ['toml'], sha512: '873Kl518Qm5ghbWadISY41rwFjee0v+2bU4twwvAw2VAJcWwj2vBo3F3hOCXfbqHaFiqc4qh6eLhkMl2YZJS0g==' },
	{ name: 'tree-sitter-typescript', version: '0.23.2', languages: ['typescript', 'tsx'], sha512: 'e04JUUKxTT53/x3Uq1zIL45DoYKVfHH4CZqwgZhPg5qYROl5nQjV+85ruFzFGZxu+QeFVbRTPDRnqL9UbU4VeA==' },
];

export const knoxGrammars = join(import.meta.dir, '../../../native/knox/grammars');

const grammarFile = (folder: string, language: string, kind: 'wasm' | 'LICENSE') => join(folder, `tree-sitter-${language}.${kind}`);

/** The files a complete folder holds. */
export function grammarFiles(folder = knoxGrammars, packages = grammarPackages) {
	return packages.flatMap(({ languages }) => languages.flatMap(language => [grammarFile(folder, language, 'wasm'), grammarFile(folder, language, 'LICENSE')]));
}

/** Writes the grammars of a package's archive, once its hash was checked. */
export async function unpackGrammars({ name, languages, sha512 }: GrammarPackage, archive: Uint8Array, folder: string) {
	const actual = createHash('sha512').update(archive).digest('base64');
	if (actual !== sha512) {
		throw new Error(`${name}: sha512 ${actual} instead of ${sha512}`);
	}
	const files = await new Bun.Archive(archive).files();
	const license = files.get('package/LICENSE') ?? files.get('package/LICENSE.md');
	for (const language of languages) {
		const wasm = files.get(`package/tree-sitter-${language}.wasm`);
		if (!wasm || !license) {
			throw new Error(`${name} has no ${wasm ? 'license' : `grammar for ${language}`}`);
		}
		writeFileSync(grammarFile(folder, language, 'LICENSE'), await license.bytes());
		writeFileSync(grammarFile(folder, language, 'wasm'), await wasm.bytes());
	}
}

/** Downloads what the folder lacks. */
export async function fetchGrammars(folder = knoxGrammars, packages = grammarPackages) {
	await Promise.all(packages.map(async grammar => {
		if (grammarFiles(folder, [grammar]).every(file => existsSync(file))) {
			return;
		}
		const { name, version, sha512 } = grammar;
		if (!sha512) {
			throw new Error(`The grammar of ${name} is not in ${folder}, where the repository has it.`);
		}
		const url = `https://registry.npmjs.org/${name}/-/${name.split('/').at(-1)}-${version}.tgz`;
		const response = await fetch(url);
		if (!response.ok) {
			throw new Error(`${url}: ${response.status}`);
		}
		await unpackGrammars(grammar, await response.bytes(), folder);
		console.log(`${name} ${version}`);
	}));
}

/** The license of each package, to be shipped with the grammars. */
export function grammarLicenses(folder = knoxGrammars, packages = grammarPackages) {
	return packages.map(({ name, version, languages }) => ({
		title: `${name} ${version}`,
		url: `https://www.npmjs.com/package/${name}`,
		license: readFileSync(grammarFile(folder, languages[0], 'LICENSE'), 'utf8'),
	}));
}

if (import.meta.main) {
	await fetchGrammars();
}
