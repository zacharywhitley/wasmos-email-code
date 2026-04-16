/**
 * WasmMachine component loader — bridges jco-transpiled v86
 * component with @tegmentum/wasi-polyfill WASI imports.
 *
 * Usage:
 *   import { loadMachine } from './loader.js'
 *
 *   const machine = await loadMachine({
 *     genDir: './gen',
 *     env: { V86_MODE: 'test' },
 *     filesystem: { '/path': bytes },
 *     stdout: (bytes) => terminal.write(bytes),
 *   })
 *   await machine.run()
 */

/**
 * Load and instantiate the v86 WASM component with polyfill WASI imports.
 *
 * @param {Object} options
 * @param {string} options.genDir - Path to jco-generated output directory
 * @param {Record<string, string>} [options.env] - Environment variables
 * @param {Record<string, Uint8Array>} [options.filesystem] - Pre-populated files
 * @param {Function} [options.onStdout] - Callback for stdout bytes
 * @param {Function} [options.onStderr] - Callback for stderr bytes
 */
export async function loadMachine(options) {
  const {
    genDir = './gen',
    env = {},
    filesystem = {},
    onStdout = null,
    onStderr = null,
  } = options

  // Step 1: Compile core WASM modules
  const coreModules = {}
  async function getCoreModule(name) {
    if (!coreModules[name]) {
      const url = `${genDir}/${name}`
      const resp = await fetch(url)
      if (!resp.ok) throw new Error(`Failed to fetch ${url}: ${resp.status}`)
      coreModules[name] = await WebAssembly.compileStreaming(resp)
    }
    return coreModules[name]
  }

  // Pre-fetch known core modules in parallel
  const moduleNames = ['v86.core.wasm', 'v86.core2.wasm', 'v86.core3.wasm', 'v86.core4.wasm']
  await Promise.all(moduleNames.map(name =>
    getCoreModule(name).catch(() => { /* optional modules may not exist */ })
  ))

  // Step 2: Build WASI imports via polyfill
  const imports = buildWasiImports(env, filesystem, onStdout, onStderr)

  // Step 3: Import the jco-generated instantiate function
  const { instantiate } = await import(`${genDir}/v86.js`)

  // Step 4: Instantiate the component
  const instance = await instantiate(getCoreModule, imports)

  return {
    instance,
    async run() {
      if (instance.run && typeof instance.run.run === 'function') {
        return instance.run.run()
      }
      throw new Error('Component has no wasi:cli/run export')
    },
  }
}

/**
 * Build the WASI import object expected by jco-generated code.
 * Keys are unversioned (e.g. 'wasi:cli/environment'), function
 * names are camelCase — this matches jco's instantiation mode.
 */
function buildWasiImports(env, filesystem, onStdout, onStderr) {
  // ---- Streams ----

  let nextHandle = 1
  const streams = new Map()

  class StdoutStream {
    handle = nextHandle++
    constructor() { streams.set(this.handle, this) }
    write(bytes) { if (onStdout) onStdout(bytes) }
  }

  class StderrStream {
    handle = nextHandle++
    constructor() { streams.set(this.handle, this) }
    write(bytes) { if (onStderr) onStderr(bytes) }
  }

  class StdinStream {
    handle = nextHandle++
    constructor() { streams.set(this.handle, this) }
  }

  const stdoutStream = new StdoutStream()
  const stderrStream = new StderrStream()
  const stdinStream = new StdinStream()

  // ---- Filesystem (minimal for snapshot restore) ----

  const fsFiles = new Map()
  const fsDirs = new Map()
  let nextFd = 10

  // Build directory tree from filesystem entries
  for (const [path, content] of Object.entries(filesystem)) {
    fsFiles.set(path, { content, fd: nextFd++ })
    const parts = path.split('/')
    for (let i = 1; i < parts.length; i++) {
      const dir = parts.slice(0, i).join('/') || '/'
      if (!fsDirs.has(dir)) {
        fsDirs.set(dir, { fd: nextFd++, path: dir })
      }
    }
  }

  // Root preopen
  const rootFd = nextFd++
  fsDirs.set('/', { fd: rootFd, path: '/' })

  // Descriptor resource tracking
  const openDescriptors = new Map()
  openDescriptors.set(rootFd, { type: 'directory', path: '/' })

  // ---- Pollable ----

  let nextPollable = 100
  class Pollable {
    handle = nextPollable++
  }

  // ---- Import object ----

  return {
    'wasi:cli/environment': {
      getEnvironment: () => Object.entries(env),
      getArguments: () => [],
      initialCwd: () => '/',
    },

    'wasi:cli/exit': {
      exit: (status) => {
        console.log(`[v86] exit(${JSON.stringify(status)})`)
      },
    },

    'wasi:cli/stdin': {
      getStdin: () => stdinStream,
    },

    'wasi:cli/stdout': {
      getStdout: () => stdoutStream,
    },

    'wasi:cli/stderr': {
      getStderr: () => stderrStream,
    },

    'wasi:cli/terminal-input': {
      TerminalInput: class { handle = nextHandle++ },
    },

    'wasi:cli/terminal-output': {
      TerminalOutput: class { handle = nextHandle++ },
    },

    'wasi:cli/terminal-stdin': {
      getTerminalStdin: () => undefined,
    },

    'wasi:cli/terminal-stdout': {
      getTerminalStdout: () => undefined,
    },

    'wasi:cli/terminal-stderr': {
      getTerminalStderr: () => undefined,
    },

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
        handle = nextHandle++
        read(_len) { return { tag: 'err', val: { tag: 'closed' } } }
        blockingRead(len) { return this.read(len) }
      },
      OutputStream: class {
        handle = nextHandle++
        checkWrite() { return 65536n }
        write(bytes) { /* no-op unless connected */ }
        blockingWriteAndFlush(bytes) { this.write(bytes) }
        flush() {}
        blockingFlush() {}
      },
    },

    'wasi:filesystem/preopens': {
      getDirectories: () => [[rootFd, '/']],
    },

    'wasi:filesystem/types': {
      Descriptor: class {
        handle = nextHandle++
      },
      filesystemErrorCode: (_err) => undefined,
    },

    'wasi:http/outgoing-handler': {
      handle: (_request, _options) => {
        throw new Error('HTTP not available in browser demo')
      },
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
        BigInt(Math.floor(Math.random() * 2**64)),
        BigInt(Math.floor(Math.random() * 2**64)),
      ],
    },

    'wasi:sockets/instance-network': {
      instanceNetwork: () => ({ handle: nextHandle++ }),
    },

    'wasi:sockets/network': {
      Network: class { handle = nextHandle++ },
    },

    'wasi:sockets/tcp': {
      TcpSocket: class { handle = nextHandle++ },
    },

    'wasi:sockets/tcp-create-socket': {
      createTcpSocket: (_family) => {
        throw new Error('TCP not available in browser demo')
      },
    },

    'wasi:sockets/udp': {
      IncomingDatagramStream: class { handle = nextHandle++ },
      OutgoingDatagramStream: class { handle = nextHandle++ },
      UdpSocket: class { handle = nextHandle++ },
    },

    'wasi:sockets/udp-create-socket': {
      createUdpSocket: (_family) => {
        throw new Error('UDP not available in browser demo')
      },
    },
  }
}
