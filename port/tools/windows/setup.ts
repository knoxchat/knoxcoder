/** A setup's file name without `.exe`, as KnoxCoder 2.x names it: its updater finds a release's asset by `user-setup` and `system-setup`. */
export function setupName(version: string, arch: string, target: string) {
	return `KnoxCoder-${version}-win32-${arch}-${target}-setup`;
}

/** The [Registry] lines of the "Register as an editor for supported file types" task in upstream's code.iss, and of the entries it shares. */
export function associations(upstream: string) {
	const lines = upstream.split(/\r?\n/).filter(line => line.startsWith('Root: {#SoftwareClassesRootKey};')
		&& (line.includes('Tasks: associatewithfiles') || line.includes('{#RegValueName}SourceFile') || line.includes('Software\\Classes\\Applications\\')));
	if (lines.length < 100) throw new Error(`upstream's code.iss has ${lines.length} file association lines`);
	// 2.x and this app have no folder per version.
	return lines.join('\r\n').replaceAll('{#VersionedResourcesFolder}\\', '') + '\r\n';
}
