const { writeFileSync } = require('node:fs');

// A main makes the host map tests/ to this extension. app-smoke runs tests/trust.js outside the test runner.
exports.activate = () => {
	const result = process.env.TSRS_TRUST_RESULT;
	if (!result) return;
	require('./tests/trust').run().then(
		() => writeFileSync(result, 'ok tsrs content mappers need every folder trusted\n'),
		error => writeFileSync(result, `${error.stack}\n`),
	);
};
