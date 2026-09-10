import type { FileSystemBackend } from './types.js';
/**
 * Build a FileSystemBackend using whichever backend fits the
 * environment.  Browsers get the real OPFS/pickers path; Node
 * (and other non-browser JS runtimes) get the in-memory backend.
 */
export declare function createFileSystem(): Promise<FileSystemBackend>;
export type { FileHandle, DirectoryHandle, WriterHandle, PickerType, OpenPickerOptions, SavePickerOptions, DirectoryPickerOptions, DirectoryEntry, DirectoryEntryInfo, FileInfo, BrowserError, PermissionState, FsResult, FileSystemBackend, } from './types.js';
export { ok, err } from './types.js';
export { createBrowserFileSystem, BrowserFileSystemBackend } from './browser.js';
export { createNodeFileSystem, NodeFileSystemBackend } from './node.js';
