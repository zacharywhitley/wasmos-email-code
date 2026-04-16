/**
 * WasmMachine component loader — bridges jco-transpiled v86
 * component with WASI imports backed by an in-memory filesystem.
 *
 * Usage:
 *   import { loadMachine } from './loader.js'
 *   const machine = await loadMachine({
 *     genDir: './gen',
 *     env: { V86_MODE: 'test' },
 *     filesystem: { '/path': bytes },
 *     onStdout: (text) => terminal.write(text),
 *   })
 *   await machine.run()
 */

export async function loadMachine(options) {
  const {
    genDir = './gen',
    env = {},
    filesystem = {},
    onStdout = null,
    onStderr = null,
  } = options

  const coreModules = {}
  async function getCoreModule(name) {
    if (!coreModules[name]) {
      const resp = await fetch(`${genDir}/${name}`)
      if (!resp.ok) throw new Error(`Failed to fetch ${genDir}/${name}: ${resp.status}`)
      coreModules[name] = await WebAssembly.compileStreaming(resp)
    }
    return coreModules[name]
  }

  await Promise.all(
    ['v86.core.wasm', 'v86.core2.wasm', 'v86.core3.wasm', 'v86.core4.wasm']
      .map(n => getCoreModule(n).catch(() => {}))
  )

  const imports = buildWasiImports(env, filesystem, onStdout, onStderr)
  const { instantiate } = await import(`${genDir}/v86.js`)
  const instance = await instantiate(getCoreModule, imports)

  return {
    instance,
    async run() {
      if (instance.run?.run) return instance.run.run()
      throw new Error('Component has no wasi:cli/run export')
    },
  }
}

// ----------------------------------------------------------------
// In-memory WASI filesystem
// ----------------------------------------------------------------

function buildMemoryFs(entries) {
  const files = new Map()
  const dirs = new Map()
  dirs.set('/', { children: new Set() })

  for (const [path, content] of Object.entries(entries)) {
    files.set(path, {
      content: content instanceof Uint8Array ? content : new Uint8Array(content),
      modified: Date.now(),
    })
    const parts = path.split('/').filter(Boolean)
    for (let i = 0; i < parts.length; i++) {
      const dir = '/' + parts.slice(0, i).join('/')
      const normalized = dir === '' ? '/' : dir
      if (!dirs.has(normalized)) {
        dirs.set(normalized, { children: new Set() })
      }
      if (i < parts.length - 1) {
        dirs.get(normalized).children.add(parts[i])
      } else {
        dirs.get(normalized).children.add(parts[i])
      }
    }
    const parentDir = '/' + parts.slice(0, -1).join('/')
    const normalParent = parentDir === '/' ? '/' : parentDir
    if (!dirs.has(normalParent)) {
      dirs.set(normalParent, { children: new Set() })
    }
  }

  return {
    isFile(path) { return files.has(path) },
    isDir(path) { return dirs.has(path) },
    readFile(path) { return files.get(path)?.content ?? null },
    readDir(path) {
      const d = dirs.get(path)
      return d ? [...d.children] : []
    },
    stat(path) {
      if (files.has(path)) {
        const f = files.get(path)
        return { type: 'file', size: BigInt(f.content.length) }
      }
      if (dirs.has(path)) return { type: 'directory', size: 0n }
      return null
    },
    writeFile(path, content) {
      files.set(path, { content, modified: Date.now() })
      const parts = path.split('/').filter(Boolean)
      const parentDir = '/' + parts.slice(0, -1).join('/')
      const parent = parentDir === '/' ? '/' : parentDir
      if (!dirs.has(parent)) dirs.set(parent, { children: new Set() })
      dirs.get(parent).children.add(parts[parts.length - 1])
    },
    createDir(path) {
      if (!dirs.has(path)) dirs.set(path, { children: new Set() })
      const parts = path.split('/').filter(Boolean)
      if (parts.length > 1) {
        const parent = '/' + parts.slice(0, -1).join('/')
        if (!dirs.has(parent)) dirs.set(parent, { children: new Set() })
        dirs.get(parent).children.add(parts[parts.length - 1])
      }
    },
    resolvePath(basePath, relative) {
      if (relative.startsWith('/')) return relative
      const base = basePath.endsWith('/') ? basePath : basePath + '/'
      const parts = (base + relative).split('/').filter(Boolean)
      const resolved = []
      for (const p of parts) {
        if (p === '..') resolved.pop()
        else if (p !== '.') resolved.push(p)
      }
      return '/' + resolved.join('/')
    },
  }
}

// ----------------------------------------------------------------
// WASI import builder
// ----------------------------------------------------------------

function buildWasiImports(env, filesystem, onStdout, onStderr) {
  const fs = buildMemoryFs(filesystem)
  let nextHandle = 1
  const enc = new TextEncoder()
  const dec = new TextDecoder()

  // ---- Streams ----

  const streamRegistry = new Map()

  class FileReadStream {
    constructor(data) {
      this.handle = nextHandle++
      this.data = data
      this.offset = 0
      streamRegistry.set(this.handle, this)
    }
    read(len) {
      if (this.offset >= this.data.length) return { tag: 'err', val: { tag: 'closed' } }
      const end = Math.min(this.offset + Number(len), this.data.length)
      const chunk = this.data.slice(this.offset, end)
      this.offset = end
      return { tag: 'ok', val: chunk }
    }
    blockingRead(len) { return this.read(len) }
  }

  class FileWriteStream {
    constructor(path) {
      this.handle = nextHandle++
      this.path = path
      this.buf = []
      streamRegistry.set(this.handle, this)
    }
    checkWrite() { return 65536n }
    write(bytes) {
      this.buf.push(new Uint8Array(bytes))
    }
    blockingWriteAndFlush(bytes) { this.write(bytes); this.flush() }
    flush() {
      if (this.buf.length > 0) {
        const total = this.buf.reduce((s, b) => s + b.length, 0)
        const merged = new Uint8Array(total)
        let off = 0
        for (const b of this.buf) { merged.set(b, off); off += b.length }
        fs.writeFile(this.path, merged)
        this.buf = []
      }
    }
    blockingFlush() { this.flush() }
  }

  class StdoutStream {
    constructor() { this.handle = nextHandle++; streamRegistry.set(this.handle, this) }
    checkWrite() { return 65536n }
    write(bytes) { if (onStdout) onStdout(dec.decode(bytes, { stream: true })) }
    blockingWriteAndFlush(bytes) { this.write(bytes) }
    flush() {}
    blockingFlush() {}
  }

  class StderrStream {
    constructor() { this.handle = nextHandle++; streamRegistry.set(this.handle, this) }
    checkWrite() { return 65536n }
    write(bytes) { if (onStderr) onStderr(dec.decode(bytes, { stream: true })) }
    blockingWriteAndFlush(bytes) { this.write(bytes) }
    flush() {}
    blockingFlush() {}
  }

  class StdinStream {
    constructor() { this.handle = nextHandle++; streamRegistry.set(this.handle, this) }
    read(_len) { return { tag: 'err', val: { tag: 'closed' } } }
    blockingRead(len) { return this.read(len) }
  }

  const stdoutStream = new StdoutStream()
  const stderrStream = new StderrStream()
  const stdinStream = new StdinStream()

  // ---- Descriptors ----

  const descriptorRegistry = new Map()

  function makeDescriptor(path, type) {
    const fd = nextHandle++
    descriptorRegistry.set(fd, { path, type })
    return fd
  }

  const rootFd = makeDescriptor('/', 'directory')

  // ---- Pollable ----

  let nextPollable = 1000
  class Pollable { constructor() { this.handle = nextPollable++ } }

  // ---- Descriptor class for jco ----

  class Descriptor {
    // jco creates instances via Object.create(Descriptor.prototype)
    // and sets a rep_ field internally. We intercept method calls
    // via the prototype.

    readViaStream(offset) {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const content = fs.readFile(info.path)
      if (!content) return { tag: 'err', val: 'no-entry' }
      const stream = new FileReadStream(content)
      stream.offset = Number(offset)
      return { tag: 'ok', val: stream }
    }

    writeViaStream(_offset) {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      return { tag: 'ok', val: new FileWriteStream(info.path) }
    }

    appendViaStream() {
      return this.writeViaStream(0n)
    }

    getType() {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      return { tag: 'ok', val: info.type === 'directory' ? 'directory' : 'regular-file' }
    }

    getFlags() {
      return { tag: 'ok', val: { read: true, write: true, mutateDirectory: true } }
    }

    stat() {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const s = fs.stat(info.path)
      if (!s) return { tag: 'err', val: 'no-entry' }
      const now = { seconds: BigInt(Math.floor(Date.now() / 1000)), nanoseconds: 0 }
      return {
        tag: 'ok',
        val: {
          type: s.type === 'directory' ? 'directory' : 'regular-file',
          linkCount: 1n,
          size: s.size,
          dataAccessTimestamp: now,
          dataModificationTimestamp: now,
          statusChangeTimestamp: now,
        },
      }
    }

    statAt(_flags, path) {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const resolved = fs.resolvePath(info.path, path)
      const s = fs.stat(resolved)
      if (!s) return { tag: 'err', val: 'no-entry' }
      const now = { seconds: BigInt(Math.floor(Date.now() / 1000)), nanoseconds: 0 }
      return {
        tag: 'ok',
        val: {
          type: s.type === 'directory' ? 'directory' : 'regular-file',
          linkCount: 1n,
          size: s.size,
          dataAccessTimestamp: now,
          dataModificationTimestamp: now,
          statusChangeTimestamp: now,
        },
      }
    }

    openAt(_dirFlags, path, openFlags, _descFlags) {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const resolved = fs.resolvePath(info.path, path)

      if (openFlags?.create && !fs.isFile(resolved) && !fs.isDir(resolved)) {
        fs.writeFile(resolved, new Uint8Array(0))
      }
      if (openFlags?.directory || fs.isDir(resolved)) {
        if (!fs.isDir(resolved)) {
          if (openFlags?.create) fs.createDir(resolved)
          else return { tag: 'err', val: 'no-entry' }
        }
        const fd = makeDescriptor(resolved, 'directory')
        const desc = Object.create(Descriptor.prototype)
        desc[symbolRscHandle] = fd
        return { tag: 'ok', val: desc }
      }
      if (!fs.isFile(resolved)) return { tag: 'err', val: 'no-entry' }
      const fd = makeDescriptor(resolved, 'file')
      const desc = Object.create(Descriptor.prototype)
      desc[symbolRscHandle] = fd
      return { tag: 'ok', val: desc }
    }

    readDirectory() {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const entries = fs.readDir(info.path)
      const dirStream = {
        handle: nextHandle++,
        entries: entries.map(name => {
          const childPath = info.path === '/' ? `/${name}` : `${info.path}/${name}`
          const s = fs.stat(childPath)
          return {
            name,
            type: s?.type === 'directory' ? 'directory' : 'regular-file',
          }
        }),
        index: 0,
      }
      streamRegistry.set(dirStream.handle, dirStream)
      return { tag: 'ok', val: dirStream }
    }

    read(length, offset) {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const content = fs.readFile(info.path)
      if (!content) return { tag: 'err', val: 'no-entry' }
      const start = Number(offset)
      const end = Math.min(start + Number(length), content.length)
      const chunk = content.slice(start, end)
      const done = end >= content.length
      return { tag: 'ok', val: [chunk, done] }
    }

    write(buffer, offset) {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const existing = fs.readFile(info.path) || new Uint8Array(0)
      const start = Number(offset)
      const end = start + buffer.length
      const newContent = new Uint8Array(Math.max(existing.length, end))
      newContent.set(existing)
      newContent.set(buffer, start)
      fs.writeFile(info.path, newContent)
      return { tag: 'ok', val: BigInt(buffer.length) }
    }

    createDirectoryAt(path) {
      const info = descriptorRegistry.get(this[symbolRscHandle])
      if (!info) return { tag: 'err', val: 'bad-descriptor' }
      const resolved = fs.resolvePath(info.path, path)
      fs.createDir(resolved)
      return { tag: 'ok', val: undefined }
    }

    renameAt(_oldFlags, oldPath, _newDesc, newPath) {
      return { tag: 'ok', val: undefined }
    }

    sync() { return { tag: 'ok', val: undefined } }
    syncData() { return { tag: 'ok', val: undefined } }
    advise() { return { tag: 'ok', val: undefined } }
    setSize() { return { tag: 'ok', val: undefined } }
    setTimes() { return { tag: 'ok', val: undefined } }
    setTimesAt() { return { tag: 'ok', val: undefined } }
    linkAt() { return { tag: 'err', val: 'unsupported' } }
    symlinkAt() { return { tag: 'err', val: 'unsupported' } }
    readlinkAt() { return { tag: 'err', val: 'no-entry' } }
    removeDirectoryAt() { return { tag: 'ok', val: undefined } }
  }

  // jco uses a symbol to store the resource handle
  const symbolRscHandle = Symbol.for('cabiRep')

  // The root descriptor for preopens
  const rootDesc = Object.create(Descriptor.prototype)
  rootDesc[symbolRscHandle] = rootFd

  // ---- Build import object ----

  return {
    'wasi:cli/environment': {
      getEnvironment: () => Object.entries(env),
      getArguments: () => [],
      initialCwd: () => '/',
    },
    'wasi:cli/exit': {
      exit: (status) => { console.log(`[v86] exit(${JSON.stringify(status)})`) },
    },
    'wasi:cli/stdin': { getStdin: () => stdinStream },
    'wasi:cli/stdout': { getStdout: () => stdoutStream },
    'wasi:cli/stderr': { getStderr: () => stderrStream },
    'wasi:cli/terminal-input': { TerminalInput: class { handle = nextHandle++ } },
    'wasi:cli/terminal-output': { TerminalOutput: class { handle = nextHandle++ } },
    'wasi:cli/terminal-stdin': { getTerminalStdin: () => undefined },
    'wasi:cli/terminal-stdout': { getTerminalStdout: () => undefined },
    'wasi:cli/terminal-stderr': { getTerminalStderr: () => undefined },
    'wasi:clocks/monotonic-clock': {
      now: () => BigInt(Math.floor(performance.now() * 1_000_000)),
      subscribeDuration: (_ns) => new Pollable(),
    },
    'wasi:clocks/wall-clock': {
      now: () => ({
        seconds: BigInt(Math.floor(Date.now() / 1000)),
        nanoseconds: (Date.now() % 1000) * 1_000_000,
      }),
    },
    'wasi:io/error': {
      Error: class {
        handle = nextHandle++
        toDebugString() { return 'io-error' }
      },
    },
    'wasi:io/poll': {
      Pollable,
      poll: (_list) => new Uint32Array([0]),
    },
    'wasi:io/streams': {
      InputStream: class {
        constructor() { this.handle = nextHandle++ }
        read(len) { return { tag: 'err', val: { tag: 'closed' } } }
        blockingRead(len) { return this.read(len) }
      },
      OutputStream: class {
        constructor() { this.handle = nextHandle++ }
        checkWrite() { return 65536n }
        write(_bytes) {}
        blockingWriteAndFlush(bytes) { this.write(bytes) }
        flush() {}
        blockingFlush() {}
      },
    },
    'wasi:filesystem/preopens': {
      getDirectories: () => [[rootDesc, '/']],
    },
    'wasi:filesystem/types': {
      Descriptor,
      filesystemErrorCode: (_err) => undefined,
    },
    'wasi:http/outgoing-handler': {
      handle: () => { throw new Error('HTTP not available in browser demo') },
    },
    'wasi:http/types': {
      Fields: class { handle = nextHandle++ },
      FutureIncomingResponse: class { handle = nextHandle++ },
      FutureTrailers: class { handle = nextHandle++ },
      IncomingBody: class { handle = nextHandle++ },
      IncomingResponse: class { handle = nextHandle++ },
      OutgoingBody: class { handle = nextHandle++ },
      OutgoingRequest: class { handle = nextHandle++ },
      RequestOptions: class { handle = nextHandle++ },
    },
    'wasi:random/insecure-seed': {
      insecureSeed: () => [
        BigInt(Math.floor(Math.random() * 2 ** 64)),
        BigInt(Math.floor(Math.random() * 2 ** 64)),
      ],
    },
    'wasi:sockets/instance-network': {
      instanceNetwork: () => ({ handle: nextHandle++ }),
    },
    'wasi:sockets/network': { Network: class { handle = nextHandle++ } },
    'wasi:sockets/tcp': { TcpSocket: class { handle = nextHandle++ } },
    'wasi:sockets/tcp-create-socket': {
      createTcpSocket: () => { throw new Error('TCP not available') },
    },
    'wasi:sockets/udp': {
      IncomingDatagramStream: class { handle = nextHandle++ },
      OutgoingDatagramStream: class { handle = nextHandle++ },
      UdpSocket: class { handle = nextHandle++ },
    },
    'wasi:sockets/udp-create-socket': {
      createUdpSocket: () => { throw new Error('UDP not available') },
    },
  }
}
