/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

// https://github.com/evanw/esbuild/issues/1492#issuecomment-893144483
// Node's import.meta.url is a string. pathToFileURL() returns a URL; web-tree-sitter's
// WASM glue does `_scriptName.startsWith("file:")` and throws TypeError if this is a URL.
export const importMetaUrl = require('url').pathToFileURL(__filename).href;
