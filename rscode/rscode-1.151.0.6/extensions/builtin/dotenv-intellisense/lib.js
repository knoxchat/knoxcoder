// The parts of the completion provider that need no vscode API (lib.test.ts).

// The calls and members that read an environment variable, ending where its name starts: JavaScript and TypeScript
// (Node, Vite, Deno, Bun), Python, Ruby, Go, Rust and PHP.
const memberLookups = [
	/process\.env\.$/,
	/import\.meta\.env\.$/,
	/Bun\.env\.$/,
];

const quotedLookups = [
	/process\.env\[\s*["'`]$/,
	/Deno\.env\.get\(\s*["'`]$/,
	/os\.environ\[\s*["']$/,
	/os\.(?:environ\.get|getenv)\(\s*["']$/,
	/ENV(?:\[|\.fetch\()\s*["']$/,
	/os\.(?:Getenv|LookupEnv)\(\s*"$/,
	/(?:env::var(?:_os)?|env!|option_env!)\(\s*"$/,
	/(?:getenv|env)\(\s*["']$/,
	/\$_(?:ENV|SERVER)\[\s*["']$/,
];
// A .env file expands `${NAME}`.
const expansion = /\$\{$/;

// The variable name typed so far when the text before the cursor reads an environment variable, else undefined.
function typedName(linePrefix, inEnvFile) {
	if (!inEnvFile) {
		// Start at the key boundary so a long run of punctuation is scanned only once.
		const [quotedName] = /(?<![\w.-])[\w.-]*$/.exec(linePrefix);
		const beforeQuotedName = linePrefix.slice(0, linePrefix.length - quotedName.length);
		if (quotedLookups.some(lookup => lookup.test(beforeQuotedName))) {
			return quotedName;
		}
	}
	const [name] = /\w*$/.exec(linePrefix);
	const before = linePrefix.slice(0, linePrefix.length - name.length);
	const reads = inEnvFile ? expansion.test(before) : memberLookups.some(lookup => lookup.test(before));
	return reads ? name : undefined;
}

// dotenv's parser (motdotla/dotenv lib/main.js LINE): a quoted value may span lines and hold `=`.
const line = /(?:^|^)\s*(?:export\s+)?([\w.-]+)(?:\s*=\s*?|:\s+?)(\s*'(?:\\'|[^'])*'|\s*"(?:\\"|[^"])*"|\s*`(?:\\`|[^`])*`|[^#\r\n]+)?\s*(?:#.*)?(?:$|$)/gm;

function variableNames(text) {
	return [...text.matchAll(line)].map(match => match[1]);
}

// `.env`, `.env.local`, `.env.production`: the files dotenv and its loaders read.
function isEnvFile(name) {
	return name === '.env' || name.startsWith('.env.');
}

module.exports = { typedName, variableNames, isEnvFile };
