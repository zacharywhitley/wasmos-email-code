/**
 * Node.js test harness for the browser instantiation path.
 *
 * Exercises the same code as loader.js + jco-generated v86.js,
 * but using Node's fs/path to load files instead of fetch().
 *
 * Usage:
 *   node web-demo/test-node.mjs demo/test-payload
 */

import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const __dirname = fileURLToPath(new URL('.', import.meta.url))
const demoDir = resolve(process.argv[2] || join(__dirname, '..', 'demo', 'test-payload'))

console.log(`Testing demo bundle: ${demoDir}`)

// ---- Step 1: Load manifest ----

const manifest = JSON.parse(readFileSync(join(demoDir, 'demo-manifest.json'), 'utf8'))
console.log(`Demo: ${manifest.name}`)
console.log(`Entries: ${manifest.entries.map(e => e.id).join(', ')}`)

// ---- Step 2: Load snapshot files into memory ----

// Find the first snapshot directory that exists
const snapshotName = ['shell-ready', 'boot-ready'].find(n =>
  existsSync(join(demoDir, 'snapshots', n, 'manifest.json'))
) || 'boot-ready'
const snapshotDir = join(demoDir, 'snapshots', snapshotName)
console.log(`Using snapshot: ${snapshotName}`)
const snapManifest = JSON.parse(readFileSync(join(snapshotDir, 'manifest.json'), 'utf8'))
console.log(`Snapshot: ${snapManifest.snapshot_id}`)

const filesystem = {}

function loadTree(dir, prefix) {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry)
    const path = prefix + '/' + entry
    if (statSync(full).isDirectory()) {
      loadTree(full, path)
    } else {
      filesystem[path] = readFileSync(full)
    }
  }
}

const machineId = snapManifest.machine_id
const snapshotId = snapManifest.snapshot_id
const fsPrefix = `/snapshots/${machineId}/${snapshotId}`
loadTree(snapshotDir, fsPrefix)
console.log(`Loaded ${Object.keys(filesystem).length} files into virtual FS`)

// ---- Step 3: Build WASI imports ----

// Import the generated v86.js instantiate function
const genDir = join(demoDir, 'gen')
const { instantiate } = await import(join(genDir, 'v86.js'))

// Build the same import object as loader.js
const env = {
  V86_MODE: 'test',
  V86_RESTORE_SNAPSHOT: `${machineId}/${snapshotId}`,
  V86_SNAPSHOT_DIR: '/snapshots',
}

let stdoutText = ''
let stderrText = ''
const decoder = new TextDecoder()

function buildMemoryFs(entries) {
  const files = new Map()
  const dirs = new Map()
  dirs.set('/', { children: new Set() })

  for (const [path, content] of Object.entries(entries)) {
    const buf = content instanceof Uint8Array ? content : new Uint8Array(content.buffer || content)
    files.set(path, { content: buf })
    const parts = path.split('/').filter(Boolean)
    for (let i = 0; i < parts.length; i++) {
      const dir = '/' + parts.slice(0, i).join('/')
      const norm = dir === '' ? '/' : dir
      if (!dirs.has(norm)) dirs.set(norm, { children: new Set() })
    }
    const parentParts = parts.slice(0, -1)
    const parent = parentParts.length === 0 ? '/' : '/' + parentParts.join('/')
    if (!dirs.has(parent)) dirs.set(parent, { children: new Set() })
    dirs.get(parent).children.add(parts[parts.length - 1])
  }

  return {
    isFile: (p) => files.has(p),
    isDir: (p) => dirs.has(p),
    readFile: (p) => files.get(p)?.content ?? null,
    readDir: (p) => [...(dirs.get(p)?.children ?? [])],
    stat: (p) => {
      if (files.has(p)) return { type: 'file', size: BigInt(files.get(p).content.length) }
      if (dirs.has(p)) return { type: 'directory', size: 0n }
      return null
    },
    writeFile: (p, c) => {
      files.set(p, { content: c })
      const parts = p.split('/').filter(Boolean)
      const parent = parts.length <= 1 ? '/' : '/' + parts.slice(0, -1).join('/')
      if (!dirs.has(parent)) dirs.set(parent, { children: new Set() })
      dirs.get(parent).children.add(parts[parts.length - 1])
    },
    createDir: (p) => {
      if (!dirs.has(p)) dirs.set(p, { children: new Set() })
    },
    resolvePath: (base, rel) => {
      if (rel.startsWith('/')) return rel
      const b = base.endsWith('/') ? base : base + '/'
      const parts = (b + rel).split('/').filter(Boolean)
      const resolved = []
      for (const p of parts) {
        if (p === '..') resolved.pop()
        else if (p !== '.') resolved.push(p)
      }
      return '/' + resolved.join('/')
    },
  }
}

const fs = buildMemoryFs(filesystem)
let nextHandle = 1
const descriptorRegistry = new Map()
const streamRegistry = new Map()

let nextPollable = 1000
class Pollable { constructor() { this.handle = nextPollable++ } }

class OutputStream {
  constructor(writeFn) {
    this.handle = nextHandle++
    this._writeFn = writeFn || (() => {})
    streamRegistry.set(this.handle, this)
  }
  checkWrite() { return 65536n }
  write(bytes) { this._writeFn(bytes) }
  blockingWriteAndFlush(bytes) { this.write(bytes) }
  flush() {}
  blockingFlush() {}
  subscribe() { return new Pollable() }
}

class InputStream {
  constructor() {
    this.handle = nextHandle++
    streamRegistry.set(this.handle, this)
  }
  read() { throw new ComponentError({ tag: 'closed' }) }
  blockingRead(len) { return this.read(len) }
  subscribe() { return new Pollable() }
}

function makeDescriptor(path, type) {
  const fd = nextHandle++
  descriptorRegistry.set(fd, { path, type })
  return fd
}

const rootFd = makeDescriptor('/', 'directory')
const symbolRscHandle = Symbol.for('cabiRep')

class ComponentError extends Error {
  constructor(payload) {
    super(typeof payload === 'string' ? payload : JSON.stringify(payload))
    this.payload = payload
  }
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
  constructor(path) {
    super()
    this.path = path
    this.buf = []
  }
  write(bytes) { this.buf.push(new Uint8Array(bytes)) }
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

// jco convention: return raw values, throw ComponentError for
// WASI error codes.  jco's trampolines wrap in {tag:'ok'}/{tag:'err'}.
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
    const info = getInfo(this)
    if (!info) {
      console.error(`[readViaStream] no info: rep=${this[Symbol.for('cabiRep')]}, keys=[${[...descriptorRegistry.keys()].slice(0,10)}]`)
      throw new ComponentError('bad-descriptor')
    }
    const content = fs.readFile(info.path)
    if (!content) {
      console.error(`[readViaStream] no content for ${info.path}`)
      throw new ComponentError('no-entry')
    }
    console.error(`[readViaStream] ${info.path}: ${content.length} bytes, offset=${offset}`)
    const stream = new FileReadStream(content); stream.offset = Number(offset)
    return stream
  }
  writeViaStream(_offset) {
    const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
    return new FileWriteStream(info.path)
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
    const entries = fs.readDir(info.path)
    const dirStream = { handle: nextHandle++, entries: entries.map(name => {
      const childPath = info.path === '/' ? `/${name}` : `${info.path}/${name}`
      const s = fs.stat(childPath)
      return { name, type: s?.type === 'directory' ? 'directory' : 'regular-file' }
    }), index: 0 }
    streamRegistry.set(dirStream.handle, dirStream)
    return dirStream
  }
  read(length, offset) {
    const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
    const content = fs.readFile(info.path); if (!content) throw new ComponentError('no-entry')
    const start = Number(offset)
    const end = Math.min(start + Number(length), content.length)
    return [content.slice(start, end), end >= content.length]
  }
  write(buffer, offset) {
    const info = getInfo(this); if (!info) throw new ComponentError('bad-descriptor')
    const existing = fs.readFile(info.path) || new Uint8Array(0)
    const start = Number(offset); const end = start + buffer.length
    const nc = new Uint8Array(Math.max(existing.length, end)); nc.set(existing); nc.set(buffer, start)
    fs.writeFile(info.path, nc)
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

const stdoutStream = new OutputStream((bytes) => {
  const text = decoder.decode(bytes, { stream: true })
  stdoutText += text
  process.stdout.write(text)
})

const stderrStream = new OutputStream((bytes) => {
  const text = decoder.decode(bytes, { stream: true })
  stderrText += text
  process.stderr.write(text)
})

const stdinStream = new InputStream()


const imports = {
  'wasi:cli/environment': {
    getEnvironment: () => Object.entries(env),
    getArguments: () => [],
    initialCwd: () => '/',
  },
  'wasi:cli/exit': { exit: (s) => { console.log(`[exit] ${JSON.stringify(s)}`) } },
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
    subscribeDuration: () => new Pollable(),
  },
  'wasi:clocks/wall-clock': {
    now: () => ({ seconds: BigInt(Math.floor(Date.now() / 1000)), nanoseconds: (Date.now() % 1000) * 1_000_000 }),
  },
  'wasi:io/error': { Error: class { handle = nextHandle++; toDebugString() { return 'io-error' } } },
  'wasi:io/poll': { Pollable, poll: () => new Uint32Array([0]) },
  'wasi:io/streams': { InputStream, OutputStream },
  'wasi:filesystem/preopens': { getDirectories: () => [[rootDesc, '/']] },
  'wasi:filesystem/types': { Descriptor, filesystemErrorCode: () => undefined },
  'wasi:http/outgoing-handler': { handle: () => { throw new Error('no HTTP') } },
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
    insecureSeed: () => [BigInt(Math.floor(Math.random() * 2**64)), BigInt(Math.floor(Math.random() * 2**64))],
  },
  'wasi:sockets/instance-network': { instanceNetwork: () => ({ handle: nextHandle++ }) },
  'wasi:sockets/network': { Network: class { handle = nextHandle++ } },
  'wasi:sockets/tcp': { TcpSocket: class { handle = nextHandle++ } },
  'wasi:sockets/tcp-create-socket': { createTcpSocket: () => { throw new Error('no TCP') } },
  'wasi:sockets/udp': {
    IncomingDatagramStream: class { handle = nextHandle++ },
    OutgoingDatagramStream: class { handle = nextHandle++ },
    UdpSocket: class { handle = nextHandle++ },
  },
  'wasi:sockets/udp-create-socket': { createUdpSocket: () => { throw new Error('no UDP') } },
}

// ---- Step 4: Compile core modules ----

console.log('Compiling core WASM modules...')
const coreModules = {}

async function getCoreModule(name) {
  if (!coreModules[name]) {
    const path = join(genDir, name)
    if (!existsSync(path)) return null
    const bytes = readFileSync(path)
    coreModules[name] = await WebAssembly.compile(bytes)
  }
  return coreModules[name]
}

for (const name of ['v86.core.wasm', 'v86.core2.wasm', 'v86.core3.wasm', 'v86.core4.wasm']) {
  try { await getCoreModule(name) } catch {}
}
console.log(`Compiled ${Object.keys(coreModules).length} core modules`)

// ---- Step 5: Instantiate ----

console.log('Instantiating component...')
const t0 = performance.now()

try {
  const instance = await instantiate(getCoreModule, imports)
  const t1 = performance.now()
  console.log(`Instantiated in ${(t1 - t0).toFixed(0)}ms`)

  console.log('Calling run()...')
  if (instance.run?.run) {
    await instance.run.run()
  } else {
    console.log('No run export found')
    console.log('Exports:', Object.keys(instance))
  }
} catch (err) {
  console.error(`\nInstantiation error: ${err.message}`)
  console.error(err.stack?.split('\n').slice(0, 5).join('\n'))
  process.exit(1)
}

console.log('\n--- Done ---')
if (stdoutText.includes('Hi')) {
  console.log('PASS: stdout contains "Hi"')
} else {
  console.log('STDOUT:', JSON.stringify(stdoutText.slice(0, 200)))
  console.log('STDERR:', JSON.stringify(stderrText.slice(0, 500)))
}
