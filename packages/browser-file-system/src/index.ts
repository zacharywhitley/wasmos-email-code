// @tegmentum/browser-file-system — JS implementation of
// browser:file-system (OPFS + user pickers + read/write).
//
// Auto-detects the environment: browser (real navigator.storage +
// FileSystemFileHandle) vs Node (in-memory backend).

import type { FileSystemBackend } from './types.js';

function isBrowser(): boolean {
    return typeof globalThis !== 'undefined' &&
        typeof (globalThis as unknown as { navigator?: { storage?: unknown } }).navigator?.storage !== 'undefined';
}

/**
 * Build a FileSystemBackend using whichever backend fits the
 * environment.  Browsers get the real OPFS/pickers path; Node
 * (and other non-browser JS runtimes) get the in-memory backend.
 */
export async function createFileSystem(): Promise<FileSystemBackend> {
    if (isBrowser()) {
        const { createBrowserFileSystem } = await import('./browser.js');
        return createBrowserFileSystem();
    }
    const { createNodeFileSystem } = await import('./node.js');
    return createNodeFileSystem();
}

export type {
    FileHandle,
    DirectoryHandle,
    WriterHandle,
    PickerType,
    OpenPickerOptions,
    SavePickerOptions,
    DirectoryPickerOptions,
    DirectoryEntry,
    DirectoryEntryInfo,
    FileInfo,
    BrowserError,
    PermissionState,
    FsResult,
    FileSystemBackend,
} from './types.js';

export { ok, err } from './types.js';
export { createBrowserFileSystem, BrowserFileSystemBackend } from './browser.js';
export { createNodeFileSystem, NodeFileSystemBackend } from './node.js';
