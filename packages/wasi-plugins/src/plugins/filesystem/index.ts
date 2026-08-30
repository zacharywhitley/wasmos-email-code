/**
 * wasi:filesystem plugin
 *
 * Provides filesystem functionality with an in-memory backend.
 *
 * Security note: This plugin defaults to no preopens (empty filesystem).
 * Explicit configuration is required to grant access to paths.
 *
 * Interfaces:
 * - wasi:filesystem/types - File descriptor operations, paths, metadata
 * - wasi:filesystem/preopens - Pre-opened directories
 *
 * NOTE ON REMOVED BACKENDS
 *
 * The upstream @tegmentum/wasi-polyfill package additionally ships
 * OPFS, IndexedDB, and overlay filesystem backends. The runtime-guest
 * bridge lane only exercises the in-memory backend, so those files
 * were intentionally NOT ported into @wasmos/wasi-plugins to keep the
 * package's browser-API surface minimal. Bring them back into this
 * subtree verbatim from upstream if a future consumer needs them.
 */

// Plugin exports
export {
  filesystemTypesPlugin,
  filesystemPreopensPlugin,
  filesystemPlugins,
  FILESYSTEM_TYPES_INTERFACE,
  FILESYSTEM_PREOPENS_INTERFACE,
} from './plugin.js'

// Types
export type {
  DescriptorType,
  DescriptorFlags,
  OpenFlags,
  PathFlags,
  Datetime,
  DescriptorStat,
  DirectoryEntry,
  FilesystemResult,
  NewTimestamp,
  Advice,
  MetadataHashValue,
  AccessType,
  SeekFrom,
  FileNode,
  DirectoryNode,
  FsNode,
} from './types.js'

export {
  FilesystemErrorCode,
  FilesystemError,
  ok,
  err,
  now,
} from './types.js'

// Implementations
export {
  memoryFilesystemImplementation,
  MemoryFileSystem,
  Descriptor,
  getGlobalFilesystemInstance,
  setGlobalFilesystem,
  resetGlobalFilesystem,
} from './impl-memory.js'

export type { PreopensConfig } from './preopens.js'
export {
  memoryPreopensImplementation,
  emptyPreopensImplementation,
} from './preopens.js'
