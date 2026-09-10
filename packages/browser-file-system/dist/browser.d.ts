import { type FileSystemBackend, type FileHandle, type DirectoryHandle, type WriterHandle, type OpenPickerOptions, type SavePickerOptions, type DirectoryPickerOptions, type DirectoryEntry, type FileInfo, type FsResult, type PermissionState } from './types.js';
export declare class BrowserFileSystemBackend implements FileSystemBackend {
    private _nextHandle;
    private readonly _files;
    private readonly _dirs;
    private readonly _writers;
    private readonly _writerCursors;
    private _mintFile;
    private _mintDir;
    private _mintWriter;
    showOpenFilePicker(options?: OpenPickerOptions): Promise<FsResult<ReadonlyArray<FileHandle>>>;
    showSaveFilePicker(options?: SavePickerOptions): Promise<FsResult<FileHandle>>;
    showDirectoryPicker(options?: DirectoryPickerOptions): Promise<FsResult<DirectoryHandle>>;
    getOriginPrivateDirectory(): Promise<FsResult<DirectoryHandle>>;
    listEntries(dir: DirectoryHandle): Promise<FsResult<ReadonlyArray<DirectoryEntry>>>;
    getFileHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<FileHandle>>;
    getDirectoryHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<DirectoryHandle>>;
    removeEntry(dir: DirectoryHandle, name: string, recursive: boolean): Promise<FsResult<void>>;
    getFileInfo(handle: FileHandle): Promise<FsResult<FileInfo>>;
    read(handle: FileHandle): Promise<FsResult<Uint8Array>>;
    readRange(handle: FileHandle, offset: bigint, length: bigint): Promise<FsResult<Uint8Array>>;
    openWriter(handle: FileHandle, keepExistingData: boolean): Promise<FsResult<WriterHandle>>;
    writeChunk(writer: WriterHandle, data: Uint8Array): Promise<FsResult<void>>;
    writeRange(writer: WriterHandle, offset: bigint, data: Uint8Array): Promise<FsResult<void>>;
    truncateWriter(writer: WriterHandle, size: bigint): Promise<FsResult<void>>;
    closeWriter(writer: WriterHandle): Promise<FsResult<void>>;
    abortWriter(writer: WriterHandle): Promise<FsResult<void>>;
    queryPermission(handle: FileHandle, readWrite: boolean): Promise<FsResult<PermissionState>>;
    requestPermission(handle: FileHandle, readWrite: boolean): Promise<FsResult<PermissionState>>;
    releaseFile(handle: FileHandle): void;
    releaseDirectory(handle: DirectoryHandle): void;
}
/** Convenience constructor — matches the Impls pattern from other
 *  wasmos JS packages. */
export declare function createBrowserFileSystem(): FileSystemBackend;
