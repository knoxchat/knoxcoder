// The encoding guess of encoding.ts (`guessEncodingByBuffer`, `guessEncodingByCandidates`) over the app's jschardet
// and iconv-lite: one request per line on stdin, `{ bytes, candidates }` with the bytes as hex, one answer per line
// on stdout, `{ encoding }` (null when there is no guess).
import { createRequire } from 'node:module';

const require = createRequire(process.env.VSCODE_NODE_MODULES + '/');
const jschardet = require('jschardet/dist/jschardet.min.js');
const iconv = require('@vscode/iconv-lite-umd/lib/iconv-lite-umd.js');

const GUESSABLE_ENCODINGS = {
	utf8: 'UTF-8', utf16le: 'UTF-16LE', utf16be: 'UTF-16BE', windows1252: 'windows-1252', windows1250: 'windows-1250',
	iso88592: 'ISO-8859-2', windows1251: 'windows-1251', cp866: 'IBM866', cp1125: 'IBM1125', iso88595: 'ISO-8859-5',
	koi8r: 'KOI8-R', windows1253: 'windows-1253', iso88597: 'ISO-8859-7', windows1255: 'windows-1255', iso88598: 'ISO-8859-8',
	cp950: 'Big5', shiftjis: 'SHIFT_JIS', eucjp: 'EUC-JP', euckr: 'EUC-KR', gb2312: 'GB2312', gbk: 'GB2312', gb18030: 'GB2312',
};
// jschardet's GB2312 detector also accepts GB18030 sequences, and GB18030 decodes GB2312 and GBK content identically.
const JSCHARDET_TO_ICONV_ENCODINGS = { ibm866: 'cp866', big5: 'cp950', gb2312: 'gb18030' };
const IGNORE_ENCODINGS = ['ascii', 'utf-16', 'utf-32'];
const AUTO_ENCODING_GUESS_MAX_BYTES = 512 * 128;

const normalizeEncoding = name => name.replace(/[^a-zA-Z0-9]/g, '').toLowerCase();
const toIconvLiteEncoding = name => JSCHARDET_TO_ICONV_ENCODINGS[normalizeEncoding(name)] || normalizeEncoding(name);
const isUTFEncoding = encoding => ['utf8', 'utf8bom', 'utf16be', 'utf16le'].includes(encoding);

function guessEncodingByBuffer(buffer, candidateGuessEncodings) {
	const limitedBuffer = buffer.subarray(0, AUTO_ENCODING_GUESS_MAX_BYTES);
	const binaryString = limitedBuffer.toString('latin1');
	const candidates = (candidateGuessEncodings ?? []).map(normalizeEncoding).filter(encoding => GUESSABLE_ENCODINGS[encoding]).map(encoding => ({ encoding, guessableName: GUESSABLE_ENCODINGS[encoding] }));
	let guessed;
	try {
		guessed = jschardet.detect(binaryString, candidates.length > 0 ? { detectEncodings: candidates.map(candidate => candidate.guessableName) } : undefined);
	} catch {
		return null;
	}
	if (!guessed?.encoding) {
		return candidates.length > 0 ? guessEncodingByCandidates(limitedBuffer, candidates.map(candidate => candidate.encoding)) : null;
	}
	if (IGNORE_ENCODINGS.includes(guessed.encoding.toLowerCase())) {
		return null;
	}
	// GBK and GB18030 are both guessed as GB2312: the first configured one that decodes the sample losslessly.
	const guessedName = normalizeEncoding(guessed.encoding);
	const matches = candidates.filter(candidate => normalizeEncoding(candidate.guessableName) === guessedName).map(candidate => candidate.encoding);
	if (matches.length > 1) {
		const [lossless] = decodeLosslessly(limitedBuffer, matches, true);
		return lossless?.encoding ?? matches[0];
	}
	return matches[0] ?? toIconvLiteEncoding(guessed.encoding);
}

function guessEncodingByCandidates(buffer, candidates) {
	try {
		new TextDecoder('utf-8', { fatal: true }).decode(buffer, { stream: true });
		return null;
	} catch (error) {
		if (!(error instanceof TypeError)) {
			throw error;
		}
	}
	const matches = decodeLosslessly(buffer, candidates.filter(candidate => !isUTFEncoding(candidate)), false);
	if (matches.length === 0 || matches.some(match => match.decoded !== matches[0].decoded)) {
		return null;
	}
	return matches[0].encoding;
}

// `decodeLosslessly`: the encodings that decode the buffer losslessly, in order; with `allowIncompleteEnd` the
// buffer may end inside a character (GB18030 characters have up to 4 bytes).
function decodeLosslessly(buffer, encodings, allowIncompleteEnd) {
	const maxIncompleteBytes = allowIncompleteEnd ? 3 : 0;
	const results = [];
	for (const encoding of encodings) {
		const decoded = iconv.getDecoder(encoding).write(buffer);
		const encoded = Buffer.from(iconv.encode(decoded, encoding));
		const incompleteBytes = buffer.byteLength - encoded.byteLength;
		if (incompleteBytes >= 0 && incompleteBytes <= maxIncompleteBytes && encoded.equals(buffer.subarray(0, encoded.byteLength))) {
			results.push({ encoding, decoded });
		}
	}
	return results;
}

let buffered = '';
for await (const chunk of Bun.stdin.stream()) {
	buffered += new TextDecoder().decode(chunk);
	let newline;
	while ((newline = buffered.indexOf('\n')) >= 0) {
		const { bytes, candidates } = JSON.parse(buffered.slice(0, newline));
		buffered = buffered.slice(newline + 1);
		let encoding = null;
		try {
			encoding = guessEncodingByBuffer(Buffer.from(bytes, 'hex'), candidates);
		} catch { }
		process.stdout.write(JSON.stringify({ encoding }) + '\n');
	}
}
