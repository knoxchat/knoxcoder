import { expect, test } from 'bun:test';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

async function annotate(log: string): Promise<string[]> {
	const file = join(tmpdir(), `annotate-failures-${process.pid}.log`);
	await Bun.write(file, log);
	const result = Bun.spawnSync(['bash', join(import.meta.dir, 'annotate-failures'), file]);
	await Bun.file(file).delete();
	expect(result.exitCode).toBe(0);
	return result.stdout.toString().split('\n').filter(Boolean);
}

const failure = (name: string) => `test ${name} ... FAILED\n`;
const report = (name: string, text: string) => `---- ${name} stdout ----\n\nthread '${name}' panicked at a.rs:1:2:\n${text}\n\n`;

test('a failed test is one annotation with its panic', async () => {
	const log = `running 2 tests\ntest a::good ... ok\n${failure('a::bad')}\nfailures:\n\n${report('a::bad', '50% of it, left: 1')}\nfailures:\n    a::bad\n\ntest result: FAILED. 1 passed; 1 failed\n`;
	expect(await annotate(log)).toEqual(["::error title=a%3A%3Abad::%0Athread 'a::bad' panicked at a.rs:1:2:%0A50%25 of it, left: 1%0A%0A%0A"]);
});

test('an error of the compiler keeps its place, and the summary of cargo is left out', async () => {
	const lines = await annotate('\x1b[1merror[E0425]\x1b[0m: cannot find value `x`\r\n  --> knox/a.rs:3:4\r\nerror: could not compile `a` due to 1 previous error\r\n');
	expect(lines).toEqual(['::error title=error[E0425]%3A cannot find value `x`::error[E0425]: cannot find value `x`%0A  --> knox/a.rs:3:4%0Aerror: could not compile `a` due to 1 previous error%0A']);
});

test('more failures than GitHub shows begin with all names, and share the rest', async () => {
	const names = Array.from({ length: 95 }, (_, index) => `module::tests::name_${index}`);
	const lines = await annotate(names.map(failure).join('') + 'failures:\n' + names.map(name => report(name, `left: ${'x'.repeat(500)}`)).join(''));
	expect(lines.length).toBeLessThanOrEqual(10);
	expect(lines[0]).toStartWith('::error title=95 failed tests%2C 95 reports::module::tests::name_0%0Amodule::tests::name_1%0A');
	const text = lines.slice(1).join('\n');
	expect(names.filter(name => !text.includes(`thread '${name}' panicked at a.rs:1:2:%0Aleft: xxx`))).toEqual([]);
	expect(Math.max(...lines.map(line => line.replaceAll('%0A', '\n').length))).toBeLessThan(4096);
});

test('a log that ends in the middle names the tests that hang', async () => {
	const slow = (name: string) => `test ${name} has been running for over 60 seconds\n`;
	const start = '     Running unittests src/lib.rs (target/debug/deps/a-1.exe)\n\nrunning 3 tests\n';
	const lines = await annotate(`${start}${slow('a::late')}${slow('a::hangs')}test a::late ... ok\n${failure('a::bad')}`);
	expect(lines).toEqual(['::error title=The tests did not end::     Running unittests src/lib.rs (target/debug/deps/a-1.exe)%0AStill running:%0Aa::hangs%0A', '::error title=1 failed tests%2C 0 reports::a::bad%0A']);
	expect(await annotate(`${start}test a::late ... ok\n`)).toEqual(['::error title=The tests did not end::     Running unittests src/lib.rs (target/debug/deps/a-1.exe)%0AStill running:%0Anothing that is known; the last result is of a::late%0A']);
});

test('a log without a failure says nothing', async () => {
	expect(await annotate('test result: ok. 3 passed\n')).toEqual([]);
});
