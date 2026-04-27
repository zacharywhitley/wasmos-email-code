/**
 * WasmMachine component loader — bridges jco-transpiled v86
 * component with WASI imports backed by an in-memory filesystem.
 *
 * jco convention: resource methods return raw values on success
 * and throw ComponentError for WASI error codes.  jco's
 * trampolines wrap returns in {tag:'ok'}/{tag:'err'} internally.
 */

export async function loadMachine(options) {
  const {
    genDir = './gen',
    env = {},
    filesystem = {},
    onStdout = null,
    onStderr = null,
    onStdinReady = null,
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

  // SharedArrayBuffer stdin ring: [writeIdx(4), readIdx(4), data(4088)]
  // Main thread writes, worker reads — no message passing needed.
  const stdinRing = options.stdinRing || null
  const stdinQueue = []  // fallback for non-SAB environments

  // Pre-load stdin so the first fd_read doesn't block in jco.
  // jco doesn't support non-blocking stdin, so without initial
  // data the run loop blocks on the first poll_stdin call.
  if (options.initialStdin) {
    const bytes = typeof options.initialStdin === 'string'
      ? new TextEncoder().encode(options.initialStdin) : options.initialStdin
    for (const b of bytes) stdinQueue.push(b)
  }

  const { imports, fs } = buildWasiImports(env, filesystem, onStdout, onStderr, stdinQueue, stdinRing)
  const { instantiate } = await import(`${genDir}/v86.js`)
  const instance = await instantiate(getCoreModule, imports)

  const enc = new TextEncoder()
  const machine = {
    instance,
    stdinRing,
    /** Read a file from the in-memory WASI filesystem (includes writes). */
    readFile(path) { return fs.readFile(path) },
    pushStdin(data) {
      const bytes = typeof data === 'string' ? enc.encode(data) : data
      if (stdinRing) {
        // Write to SharedArrayBuffer ring
        const view = new Int32Array(stdinRing)
        const buf = new Uint8Array(stdinRing, 8, 4088)
        for (const b of bytes) {
          const wi = Atomics.load(view, 0)
          const ri = Atomics.load(view, 1)
          const next = (wi + 1) % 4088
          if (next === ri) continue // full, drop
          buf[wi] = b
          Atomics.store(view, 0, next)
        }
      } else {
        for (const b of bytes) stdinQueue.push(b)
      }
    },
    async run() {
      if (instance.run?.run) return instance.run.run()
      throw new Error('Component has no wasi:cli/run export')
    },
  }

  if (onStdinReady) onStdinReady(machine.pushStdin)
  return machine
}

// ----------------------------------------------------------------

function buildMemoryFs(entries) {
  const files = new Map()
  const dirs = new Map()
  dirs.set('/', { children: new Set() })
  for (const [path, content] of Object.entries(entries)) {
    let buf
    if (content instanceof Uint8Array && content.buffer instanceof SharedArrayBuffer) {
      // SharedArrayBuffer-backed file — use directly (enables cross-thread reads)
      buf = content
    } else {
      buf = content instanceof Uint8Array ? content : new Uint8Array(content.buffer || content)
    }
    files.set(path, { content: buf })
    const parts = path.split('/').filter(Boolean)
    for (let i = 0; i < parts.length; i++) {
      const dir = i === 0 ? '/' : '/' + parts.slice(0, i).join('/')
      if (!dirs.has(dir)) dirs.set(dir, { children: new Set() })
    }
    const parent = parts.length <= 1 ? '/' : '/' + parts.slice(0, -1).join('/')
    if (!dirs.has(parent)) dirs.set(parent, { children: new Set() })
    dirs.get(parent).children.add(parts[parts.length - 1])
  }
  return {
    isFile: p => files.has(p),
    isDir: p => dirs.has(p),
    readFile: p => files.get(p)?.content ?? null,
    readDir: p => [...(dirs.get(p)?.children ?? [])],
    stat: p => {
      if (files.has(p)) return { type: 'file', size: BigInt(files.get(p).content.length) }
      if (dirs.has(p)) return { type: 'directory', size: 0n }
      return null
    },
    writeFile: (p, c) => {
      const existing = files.get(p)
      if (existing?.content?.buffer instanceof SharedArrayBuffer
          && c.length <= existing.content.length) {
        existing.content.set(c)
      } else {
        files.set(p, { content: c })
      }
      const parts = p.split('/').filter(Boolean)
      const parent = parts.length <= 1 ? '/' : '/' + parts.slice(0, -1).join('/')
      if (!dirs.has(parent)) dirs.set(parent, { children: new Set() })
      dirs.get(parent).children.add(parts[parts.length - 1])
      // Sync workspace files to main thread for persistence
      if (typeof self !== 'undefined' && self.postMessage && p.startsWith('/workspace/')) {
        const copy = new Uint8Array(c.length)
        copy.set(c)
        self.postMessage({ type: 'workspace-write', path: p, data: copy }, [copy.buffer])
      }
    },
    createDir: p => { if (!dirs.has(p)) dirs.set(p, { children: new Set() }) },
    resolvePath: (base, rel) => {
      if (rel.startsWith('/')) return rel
      const parts = ((base.endsWith('/') ? base : base + '/') + rel).split('/').filter(Boolean)
      const resolved = []
      for (const p of parts) { if (p === '..') resolved.pop(); else if (p !== '.') resolved.push(p) }
      return '/' + resolved.join('/')
    },
  }
}

class ComponentError extends Error {
  constructor(payload) {
    super(typeof payload === 'string' ? payload : JSON.stringify(payload))
    this.payload = payload
  }
}

function buildWasiImports(envVars, filesystem, onStdout, onStderr, stdinQueue, stdinRing) {
  const fs = buildMemoryFs(filesystem)
  const _fs = fs  // capture for return
  let nextHandle = 1
  const dec = new TextDecoder()
  const enc = new TextEncoder()
  const descriptorRegistry = new Map()
  const streamRegistry = new Map()
  const symbolRscHandle = Symbol.for('cabiRep')

  let nextPollable = 1000
  class Pollable { constructor() { this.handle = nextPollable++ } }

  class OutputStream {
    constructor(writeFn) {
      this.handle = nextHandle++
      this._writeFn = writeFn || (() => {})
      this._totalBytes = 0
      streamRegistry.set(this.handle, this)
    }
    checkWrite() { return 65536n }
    write(bytes) {
      this._totalBytes += bytes.length
      this._writeFn(bytes)
    }
    blockingWriteAndFlush(bytes) {
      this._totalBytes += bytes.length
      this._writeFn(bytes)
    }
    flush() {}
    blockingFlush() {}
    subscribe() { return new Pollable() }
  }
  // Log large writes (likely disk) after 1 second
  setTimeout(() => {
    for (const [h, s] of streamRegistry) {
      if (s._totalBytes > 10000) {
        console.log('[WASI] stream handle='+h, 'class='+s.constructor.name, 'totalBytes='+s._totalBytes, s.path || '')
      }
    }
  }, 5000)

  function readStdinRing(maxLen) {
    if (!stdinRing) return null
    const view = new Int32Array(stdinRing)
    const buf = new Uint8Array(stdinRing, 8, 4088)
    const ri = Atomics.load(view, 1)
    const wi = Atomics.load(view, 0)
    if (ri === wi) return null
    const avail = ri < wi ? wi - ri : 4088 - ri + wi
    const n = Math.min(maxLen, avail)
    const chunk = new Uint8Array(n)
    for (let i = 0; i < n; i++) chunk[i] = buf[(ri + i) % 4088]
    Atomics.store(view, 1, (ri + n) % 4088)
    return chunk
  }

  class InputStream {
    constructor() { this.handle = nextHandle++; streamRegistry.set(this.handle, this) }
    read(len) {
      const ring = readStdinRing(Number(len))
      if (ring) return ring
      if (stdinQueue.length > 0) {
        const n = Math.min(Number(len), stdinQueue.length)
        const chunk = new Uint8Array(n)
        for (let i = 0; i < n; i++) chunk[i] = stdinQueue.shift()
        return chunk
      }
      // No data — must NOT return empty (signals EOF).
      // Throw a stream error that the WASI adapter treats as EAGAIN.
      throw new ComponentError({ tag: 'last-operation-failed', val: { handle: 0 } })
    }
    blockingRead(len) {
      // Check stdinQueue first (has pre-loaded initial bytes)
      if (stdinQueue.length > 0) {
        const n = Math.min(Number(len), stdinQueue.length)
        const chunk = new Uint8Array(n)
        for (let i = 0; i < n; i++) chunk[i] = stdinQueue.shift()
        return chunk
      }
      // Quick check of SAB ring — don't block long so the run
      // loop can continue processing guest execution.
      if (stdinRing) {
        const view = new Int32Array(stdinRing)
        const ring = readStdinRing(Number(len))
        if (ring) return ring
        Atomics.wait(view, 0, Atomics.load(view, 0), 1)
      }
      // No data — return a single null byte to prevent EOF.
      // fd_read returning 0 bytes = EOF in POSIX, killing the shell.
      // A null byte (0x00) is harmless — serial terminals ignore it.
      return new Uint8Array([0])
    }
    subscribe() { return new Pollable() }
  }

  class FileReadStream extends InputStream {
    constructor(data) {
      super()
      this.data = data instanceof Uint8Array ? data : new Uint8Array(data.buffer || data)
      this.offset = 0
    }
    read(len) {
      if (this.offset >= this.data.length) throw new ComponentError({ tag: 'closed' })
      const end = Math.min(this.offset + Number(len), this.data.length)
      const chunk = this.data.slice(this.offset, end)
      this.offset = end
      return chunk
    }
    blockingRead(len) { return this.read(len) }
  }

  class FileWriteStream extends OutputStream {
    constructor(path, startOffset) {
      super()
      this.path = path
      this.buf = []
      this.cursor = Number(startOffset || 0)
      if (path.includes('disk') && !FileWriteStream._logged) {
        FileWriteStream._logged = true
        console.log('[WASI] FileWriteStream created for', path, 'offset='+this.cursor)
      }
    }
    write(bytes) { this.buf.push(new Uint8Array(bytes)) }
    flush() {
      if (this.buf.length === 0) return
      if (this.path.includes('disk') && !FileWriteStream._flushed) {
        FileWriteStream._flushed = true
        const total = this.buf.reduce((s, b) => s + b.length, 0)
        const existing = fs.readFile(this.path)
        console.log('[WASI] FileWriteStream.flush', this.path, 'cursor='+this.cursor, 'bytes='+total, 'SAB='+(existing?.buffer instanceof SharedArrayBuffer), 'fileSize='+(existing?.length||0))
      }
      const existing = fs.readFile(this.path) || new Uint8Array(0)

      if (existing.buffer instanceof SharedArrayBuffer) {
        // Write at cursor position within SAB
        let off = this.cursor
        for (const b of this.buf) {
          if (off + b.length <= existing.length) existing.set(b, off)
          off += b.length
        }
        this.cursor = off
      } else {
        // Expand file if needed, write at cursor position
        const chunkTotal = this.buf.reduce((s, b) => s + b.length, 0)
        const needed = this.cursor + chunkTotal
        const nc = new Uint8Array(Math.max(existing.length, needed))
        nc.set(existing)
        let off = this.cursor
        for (const b of this.buf) { nc.set(b, off); off += b.length }
        fs.writeFile(this.path, nc)
        this.cursor = off
      }
      this.buf = []
    }
    blockingWriteAndFlush(bytes) { this.write(bytes); this.flush() }
    blockingFlush() { this.flush() }
  }

  const stdoutStream = new OutputStream(bytes => { if (onStdout) onStdout(dec.decode(bytes, { stream: true })) })
  const stderrStream = new OutputStream(bytes => { if (onStderr) onStderr(dec.decode(bytes, { stream: true })) })
  const stdinStream = new InputStream()

  function makeDescriptor(path, type) {
    const fd = nextHandle++
    descriptorRegistry.set(fd, { path, type })
    return fd
  }
  const rootFd = makeDescriptor('/', 'directory')

  function getInfo(self) {
    const rep = self[Symbol.for('cabiRep')]
    return descriptorRegistry.get(rep) ?? descriptorRegistry.get(self[symbolRscHandle])
  }
  function makeStat(s) {
    const now = { seconds: BigInt(Math.floor(Date.now() / 1000)), nanoseconds: 0 }
    return { type: s.type === 'directory' ? 'directory' : 'regular-file', linkCount: 1n, size: s.size, dataAccessTimestamp: now, dataModificationTimestamp: now, statusChangeTimestamp: now }
  }
  function makeDesc(path, type) {
    const fd = makeDescriptor(path, type)
    const d = Object.create(Descriptor.prototype)
    d[symbolRscHandle] = fd
    return d
  }

  class Descriptor {
    readViaStream(offset) {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      const content = fs.readFile(info.path); if (!content) throw new ComponentError('no-entry')
      const stream = new FileReadStream(content); stream.offset = Number(offset)
      return stream
    }
    writeViaStream(offset) {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      return new FileWriteStream(info.path, offset)
    }
    appendViaStream() { return this.writeViaStream(0n) }
    getType() {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      return info.type === 'directory' ? 'directory' : 'regular-file'
    }
    getFlags() { return { read: true, write: true, mutateDirectory: true } }
    stat() {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      const s = fs.stat(info.path); if (!s) throw new ComponentError('no-entry')
      return makeStat(s)
    }
    statAt(_flags, path) {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      const s = fs.stat(fs.resolvePath(info.path, path)); if (!s) throw new ComponentError('no-entry')
      return makeStat(s)
    }
    openAt(_dirFlags, path, openFlags, _descFlags) {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      const resolved = fs.resolvePath(info.path, path)
      if (openFlags?.create && !fs.isFile(resolved) && !fs.isDir(resolved))
        fs.writeFile(resolved, new Uint8Array(0))
      if (openFlags?.directory || fs.isDir(resolved)) {
        if (!fs.isDir(resolved)) {
          if (openFlags?.create) fs.createDir(resolved)
          else throw new ComponentError('no-entry')
        }
        return makeDesc(resolved, 'directory')
      }
      if (!fs.isFile(resolved)) throw new ComponentError('no-entry')
      return makeDesc(resolved, 'file')
    }
    readDirectory() {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      return { handle: nextHandle++, entries: fs.readDir(info.path).map(name => {
        const p = info.path === '/' ? `/${name}` : `${info.path}/${name}`
        const s = fs.stat(p)
        return { name, type: s?.type === 'directory' ? 'directory' : 'regular-file' }
      }), index: 0 }
    }
    read(length, offset) {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      const content = fs.readFile(info.path); if (!content) throw new ComponentError('no-entry')
      const start = Number(offset); const end = Math.min(start + Number(length), content.length)
      return [content.slice(start, end), end >= content.length]
    }
    write(buffer, offset) {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      const existing = fs.readFile(info.path) || new Uint8Array(0)
      const start = Number(offset); const end = start + buffer.length
      if (info.path.includes('disk') && !this._loggedWrite) {
        this._loggedWrite = true
        console.log('[WASI] Descriptor.write', info.path, 'offset='+start, 'len='+buffer.length, 'SAB='+(existing.buffer instanceof SharedArrayBuffer), 'fileSize='+existing.length)
      }
      if (existing.buffer instanceof SharedArrayBuffer && end <= existing.length) {
        // In-place write to SharedArrayBuffer — no reallocation
        existing.set(buffer, start)
      } else {
        const nc = new Uint8Array(Math.max(existing.length, end)); nc.set(existing); nc.set(buffer, start)
        fs.writeFile(info.path, nc)
      }
      return BigInt(buffer.length)
    }
    createDirectoryAt(path) {
      const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
      fs.createDir(fs.resolvePath(info.path, path))
    }
    renameAt() {}
    sync() {}
    syncData() {}
    advise() {}
    setSize() {}
    setTimes() {}
    setTimesAt() {}
    linkAt() { throw new ComponentError('unsupported') }
    symlinkAt() { throw new ComponentError('unsupported') }
    readlinkAt() { throw new ComponentError('no-entry') }
    removeDirectoryAt() {}
    metadataHash() { return { upper: 0n, lower: 0n } }
    metadataHashAt() { return { upper: 0n, lower: 0n } }
  }

  const rootDesc = Object.create(Descriptor.prototype)
  rootDesc[symbolRscHandle] = rootFd

  return { fs: _fs, imports: {
    'wasi:cli/environment': {
      getEnvironment: () => {
        // Inject V86_STDIN_SAB=1 when SAB ring is available so the
        // component knows to check the SAB for stdin instead of fd_read.
        const entries = Object.entries(envVars)
        if (stdinRing) entries.push(['V86_STDIN_SAB', '1'])
        return entries
      },
      getArguments: () => [],
      initialCwd: () => '/',
    },
    'wasi:cli/exit': { exit: s => console.log(`[v86] exit(${JSON.stringify(s)})`) },
    'wasi:cli/stdin': { getStdin: () => stdinStream },
    'wasi:cli/stdout': { getStdout: () => stdoutStream },
    'wasi:cli/stderr': { getStderr: () => stderrStream },
    'wasi:cli/terminal-input': { TerminalInput: class { constructor() { this.handle = nextHandle++ } } },
    'wasi:cli/terminal-output': { TerminalOutput: class { constructor() { this.handle = nextHandle++ } } },
    'wasi:cli/terminal-stdin': { getTerminalStdin: () => undefined },
    'wasi:cli/terminal-stdout': { getTerminalStdout: () => undefined },
    'wasi:cli/terminal-stderr': { getTerminalStderr: () => undefined },
    'wasi:clocks/monotonic-clock': {
      now: () => BigInt(Math.floor(performance.now() * 1_000_000)),
      subscribeDuration: () => new Pollable(),
    },
    'wasi:clocks/wall-clock': {
      now: () => ({ seconds: BigInt(Math.floor(Date.now() / 1000)), nanoseconds: (Date.now() % 1000) * 1_000_000 }),
    },
    'wasi:io/error': { Error: class { constructor() { this.handle = nextHandle++ } toDebugString() { return 'io-error' } } },
    'wasi:io/poll': { Pollable, poll: () => new Uint32Array([0]) },
    'wasi:io/streams': { InputStream, OutputStream },
    'wasi:filesystem/preopens': { getDirectories: () => [[rootDesc, '/']] },
    'wasi:filesystem/types': { Descriptor, filesystemErrorCode: () => undefined },
    'wasi:http/outgoing-handler': { handle: () => { throw new Error('no HTTP') } },
    'wasi:http/types': {
      Fields: class { constructor() { this.handle = nextHandle++ } }, FutureIncomingResponse: class { constructor() { this.handle = nextHandle++ } },
      FutureTrailers: class { constructor() { this.handle = nextHandle++ } }, IncomingBody: class { constructor() { this.handle = nextHandle++ } },
      IncomingResponse: class { constructor() { this.handle = nextHandle++ } }, OutgoingBody: class { constructor() { this.handle = nextHandle++ } },
      OutgoingRequest: class { constructor() { this.handle = nextHandle++ } }, RequestOptions: class { constructor() { this.handle = nextHandle++ } },
    },
    'wasi:random/random': { getRandomBytes: (len) => { const buf = new Uint8Array(Number(len)); crypto.getRandomValues(buf); return buf } },
    'wasi:random/insecure': { getInsecureRandomBytes: (len) => { const buf = new Uint8Array(Number(len)); crypto.getRandomValues(buf); return buf }, getInsecureRandomU64: () => BigInt(Math.floor(Math.random() * 2**64)) },
    'wasi:random/insecure-seed': { insecureSeed: () => [BigInt(Math.floor(Math.random() * 2**64)), BigInt(Math.floor(Math.random() * 2**64))] },
    'wasi:sockets/instance-network': { instanceNetwork: () => ({ handle: nextHandle++ }) },
    'wasi:sockets/network': { Network: class { constructor() { this.handle = nextHandle++ } } },
    'wasi:sockets/tcp': { TcpSocket: class { constructor() { this.handle = nextHandle++ } } },
    'wasi:sockets/tcp-create-socket': { createTcpSocket: () => { throw new Error('no TCP') } },
    'wasi:sockets/udp': { IncomingDatagramStream: class { constructor() { this.handle = nextHandle++ } }, OutgoingDatagramStream: class { constructor() { this.handle = nextHandle++ } }, UdpSocket: class { constructor() { this.handle = nextHandle++ } } },
    'wasi:sockets/udp-create-socket': { createUdpSocket: () => { throw new Error('no UDP') } },
  }}
}
