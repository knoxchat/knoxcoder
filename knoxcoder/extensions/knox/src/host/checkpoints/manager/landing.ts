/**
 * Landing checkpoints (ORG-181): the undo of one Department landing.
 *
 * A normal capture leaves out large files, some extensions, and ignored
 * paths, and it trusts the watcher for what changed. A landing must be able
 * to undo every path it writes, so its checkpoint also records the exact
 * bytes (and mode, or absence) of those paths in `landingFiles`.
 *
 * `landingFiles` is kept apart from `fileSnapshots` on purpose: a path the
 * normal scan never sees would look deleted to the next capture.
 */

import * as fs from 'node:fs';
import * as path from 'node:path';

import { createKnoxLogger } from 'core/util/knoxLog';

import { blobExists, getBlob, hashBlobBytes, putBlob } from '../store/blobStore';
import { withStoreLock } from '../store/storeLock';
import { readBlobOptions, writeBlobOptions } from './blobCrypto';
import { createCheckpointRecord } from './create';
import type { CheckpointEngineHost } from './host';
import { toPosixRelative } from './pathFilter';
import { computeDiskStorageBytes, getStoragePath, readCheckpointRecord } from './persistence';
import { removeEmptyDirectories } from './restore';
import { removeRestoreTempFile, replaceWithRestoreTemp, restoreTempPath } from './restoreJournal';
import type {
    LandingCheckpointOptions,
    LandingCheckpointResult,
    LandingFileState,
    RestoreFilesResult,
} from './types';
import { resolveWorkspaceRelativePath } from './workspace';

const log = createKnoxLogger('Checkpoints');

/** Largest file a landing may overwrite. */
export const MAX_LANDING_FILE_BYTES = 64 * 1024 * 1024;
/** Bytes referenced checkpoints may use above the user's checkpoint quota. */
export const LANDING_STORAGE_HEADROOM_BYTES = 2 * 1024 * 1024 * 1024;

type Probe =
    | { path: string; fullPath: string; stats?: fs.Stats }
    | { path: string; problem: string };

async function probe(host: CheckpointEngineHost, rawPath: string): Promise<Probe> {
    const relativePath = toPosixRelative(rawPath);
    const resolved = resolveWorkspaceRelativePath(host, relativePath);
    if (!resolved.ok) {
        return { path: relativePath, problem: 'is outside the workspace' };
    }
    // A symlink anywhere on the path would make the write land somewhere else.
    const root = path.resolve(host.currentWorkspacePath!);
    const segments = path.relative(root, resolved.fullPath).split(path.sep);
    let current = root;
    for (let i = 0; i < segments.length; i++) {
        current = path.join(current, segments[i]);
        let stats: fs.Stats;
        try {
            stats = await fs.promises.lstat(current);
        } catch (error) {
            const code = (error as NodeJS.ErrnoException).code;
            if (code === 'ENOENT') {
                return { path: relativePath, fullPath: resolved.fullPath };
            }
            return { path: relativePath, problem: `cannot be read (${code ?? 'unknown error'})` };
        }
        if (stats.isSymbolicLink()) {
            return { path: relativePath, problem: 'is or goes through a symlink' };
        }
        const last = i === segments.length - 1;
        if (last && !stats.isFile()) {
            return { path: relativePath, problem: 'is not a regular file' };
        }
        if (!last && !stats.isDirectory()) {
            return { path: relativePath, problem: 'has a file where a directory is needed' };
        }
        if (last) {
            return stats.size > MAX_LANDING_FILE_BYTES
                ? { path: relativePath, problem: `is larger than ${MAX_LANDING_FILE_BYTES / 1024 / 1024} MB` }
                : { path: relativePath, fullPath: resolved.fullPath, stats };
        }
    }
    return { path: relativePath, problem: 'is not a file' };
}

/** Exact state of `paths`, bytes stored as blobs. Throws when one cannot be captured. */
export async function captureLandingFiles(
    host: CheckpointEngineHost,
    paths: readonly string[],
): Promise<LandingFileState[]> {
    const states: LandingFileState[] = [];
    const writeOptions = await writeBlobOptions(host);
    for (const relativePath of [...new Set(paths)].sort()) {
        const found = await probe(host, relativePath);
        if ('problem' in found) {
            throw new Error(`${found.path} ${found.problem}`);
        }
        if (!found.stats) {
            states.push({ path: found.path, absent: true });
            continue;
        }
        const bytes = await fs.promises.readFile(found.fullPath);
        await putBlob(getStoragePath(host), bytes, writeOptions);
        states.push({
            path: found.path,
            hash: hashBlobBytes(bytes),
            size: bytes.length,
            mode: found.stats.mode & 0o777,
        });
    }
    return states;
}

export async function createLandingCheckpointRecord(
    host: CheckpointEngineHost,
    options: LandingCheckpointOptions,
): Promise<LandingCheckpointResult> {
    await host.whenReady();
    if (!host.initialized || !host.currentWorkspacePath) {
        return { problem: 'the checkpoint system is not ready' };
    }
    const problems: string[] = [];
    for (const relativePath of new Set(options.paths)) {
        const found = await probe(host, relativePath);
        if ('problem' in found) {
            problems.push(`${found.path} ${found.problem}`);
        }
    }
    if (problems.length > 0) {
        const shown = problems.slice(0, 5).join('; ');
        return { problem: `an undo cannot cover it: ${shown}${problems.length > 5 ? ` (+${problems.length - 5} more)` : ''}` };
    }
    if (host.maxStorageBytes > 0) {
        const usage = await computeDiskStorageBytes(host);
        if (usage > host.maxStorageBytes + LANDING_STORAGE_HEADROOM_BYTES) {
            return { problem: 'checkpoint storage is full; delete old checkpoints or raise the quota' };
        }
    }
    // The manifest is saved under the same lock the blobs were written under,
    // so another window's GC cannot take them in between.
    const id = await withStoreLock(getStoragePath(host), () => createCheckpointRecord(host, {
        description: options.description,
        tags: options.tags,
        landingPaths: [...options.paths],
        allowEmpty: true,
    }));
    if (!id) {
        return { problem: 'could not take a workspace checkpoint' };
    }
    const record = await readCheckpointRecord(host, id);
    const states = record.status === 'ok' ? record.checkpoint.landingFiles : undefined;
    if (!states) {
        return { problem: 'the workspace checkpoint could not be read back' };
    }
    for (const state of states) {
        if (state.hash && !(await blobExists(getStoragePath(host), state.hash))) {
            return { problem: `the workspace checkpoint is missing the bytes of ${state.path}` };
        }
    }
    return { id };
}

/** Put one recorded state back: bytes and mode, or absence. */
export async function writeLandingFile(host: CheckpointEngineHost, state: LandingFileState): Promise<void> {
    const found = await probe(host, state.path);
    if ('problem' in found) {
        throw new Error(`${found.path} ${found.problem}`);
    }
    if (state.absent) {
        await fs.promises.rm(found.fullPath, { force: true });
        await removeEmptyDirectories(host, path.dirname(found.fullPath));
        return;
    }
    const bytes = await getBlob(getStoragePath(host), state.hash!, await readBlobOptions(host));
    if (found.stats && (await fs.promises.readFile(found.fullPath)).equals(bytes)) {
        if (state.mode !== undefined && (found.stats.mode & 0o777) !== state.mode) {
            await fs.promises.chmod(found.fullPath, state.mode);
        }
        return;
    }
    await fs.promises.mkdir(path.dirname(found.fullPath), { recursive: true });
    const tempPath = restoreTempPath(found.fullPath);
    try {
        await fs.promises.writeFile(tempPath, bytes);
        if (state.mode !== undefined) {
            await fs.promises.chmod(tempPath, state.mode);
        }
        await replaceWithRestoreTemp(tempPath, found.fullPath);
    } catch (error) {
        await removeRestoreTempFile(found.fullPath);
        throw error;
    }
}

/** Restore only `paths` from a landing checkpoint. Nothing else on the tree is touched. */
export async function restoreLandingCheckpointFiles(
    host: CheckpointEngineHost,
    checkpointId: string,
    paths: readonly string[],
): Promise<RestoreFilesResult> {
    const record = await readCheckpointRecord(host, checkpointId);
    if (record.status !== 'ok' || !record.checkpoint.landingFiles) {
        return {
            success: false,
            restoredFiles: [],
            failedFiles: [{ path: '*', error: `${checkpointId} is not a readable landing checkpoint` }],
        };
    }
    const states = new Map(record.checkpoint.landingFiles.map((state) => [state.path, state]));
    const restoredFiles: string[] = [];
    const failedFiles: Array<{ path: string; error: string }> = [];
    for (const raw of new Set(paths)) {
        const relativePath = toPosixRelative(raw);
        const state = states.get(relativePath);
        try {
            if (!state) {
                throw new Error('not recorded in this landing checkpoint');
            }
            await writeLandingFile(host, state);
            restoredFiles.push(relativePath);
        } catch (error) {
            failedFiles.push({ path: relativePath, error: error instanceof Error ? error.message : String(error) });
        }
    }
    log.info(`Landing restore from ${checkpointId}: ${restoredFiles.length} restored, ${failedFiles.length} failed`);
    return { success: failedFiles.length === 0, restoredFiles, failedFiles };
}
