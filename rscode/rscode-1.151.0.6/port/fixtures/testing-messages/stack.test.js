const assert = require('assert');

function sum(a, b) {
	return a + b;
}

test('fails with a stack', () => {}); // stack

assert.strictEqual(sum(2, 2), 4);
