/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * RPM header tags cannot be empty (`error: Empty tag: Recommends:`).
 * When the value list is empty, omit the line so rpmbuild can parse the spec.
 */
export function rpmOptionalHeader(name: string, values: readonly string[]): string {
	const joined = values.map(value => value.trim()).filter(Boolean).join(', ');
	return joined ? `${name}: ${joined}` : '';
}
