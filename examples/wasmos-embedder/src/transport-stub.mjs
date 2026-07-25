// Stub implementation of `wasmos:host/transport@0.1.0`.
//
// Post-ADR-010 Phase 2A: the componentized runtime-guest imports the
// transport interface (40 CM-native primitives — see
// `~/git/wasm-cm/wit/wasmos-host/transport.wit`). To boot the guest on
// Node, jco needs those imports resolvable as ESM. Rust (Task 51/53)
// and JVM (Task 55) have real wasmtime/Endive-backed host bodies for
// this interface; the Node lane's equivalent (a `WebAssembly.*`-backed
// HostEngine) is a follow-on task and does not exist yet.
//
// Until it lands, every primitive throws a tagged "not implemented"
// error. Any harness call that reaches these stubs surfaces as a
// jco-lifted exception whose `.message` contains
// `NODE_TRANSPORT_NOT_IMPLEMENTED`. The harness pins that receipt —
// mirrors `hosts/rust-cm/tests/sandwich.rs`'s
// `PHASE2B_HOST_FUNC_DISPATCH_STUB` arm at a different point on the
// migration curve (Node is at "no transport at all" while Rust is at
// "transport wired, host-func dispatch back stubbed").

const TAG = "NODE_TRANSPORT_NOT_IMPLEMENTED";

function nope(name) {
  return () => {
    throw new Error(`${TAG}: wasmos:host/transport.${name} — Node lane HostEngine not implemented yet (see src/transport-stub.mjs header)`);
  };
}

export const hostEngineCapabilities = nope("host-engine-capabilities");
export const hostCompile = nope("host-compile");
export const hostInstantiate = nope("host-instantiate");
export const hostInstantiateWithImports = nope("host-instantiate-with-imports");
export const hostInstanceExportFunc = nope("host-instance-export-func");
export const hostInstanceExportMemory = nope("host-instance-export-memory");
export const hostInstanceExportTable = nope("host-instance-export-table");
export const hostInstanceExportGlobal = nope("host-instance-export-global");
export const hostFuncTypeOf = nope("host-func-type-of");
export const hostFuncTypeSize = nope("host-func-type-size");
export const hostCall = nope("host-call");
export const hostCreateHostFunc = nope("host-create-host-func");
export const hostMemoryTypeOf = nope("host-memory-type-of");
export const hostMemorySizePages = nope("host-memory-size-pages");
export const hostMemoryGrow = nope("host-memory-grow");
export const hostMemoryRead = nope("host-memory-read");
export const hostMemoryWrite = nope("host-memory-write");
export const hostMemoryReadU8 = nope("host-memory-read-u8");
export const hostMemoryReadU16 = nope("host-memory-read-u16");
export const hostMemoryReadU32 = nope("host-memory-read-u32");
export const hostMemoryReadU64 = nope("host-memory-read-u64");
export const hostMemoryReadF32 = nope("host-memory-read-f32");
export const hostMemoryReadF64 = nope("host-memory-read-f64");
export const hostMemoryWriteU8 = nope("host-memory-write-u8");
export const hostMemoryWriteU16 = nope("host-memory-write-u16");
export const hostMemoryWriteU32 = nope("host-memory-write-u32");
export const hostMemoryWriteU64 = nope("host-memory-write-u64");
export const hostMemoryWriteF32 = nope("host-memory-write-f32");
export const hostMemoryWriteF64 = nope("host-memory-write-f64");
export const hostTableTypeOf = nope("host-table-type-of");
export const hostTableSize = nope("host-table-size");
export const hostTableGrow = nope("host-table-grow");
export const hostTableGet = nope("host-table-get");
export const hostTableSet = nope("host-table-set");
export const hostGlobalTypeOf = nope("host-global-type-of");
export const hostGlobalGet = nope("host-global-get");
export const hostGlobalSet = nope("host-global-set");
export const hostReleaseModule = nope("host-release-module");
export const hostReleaseInstance = nope("host-release-instance");
export const hostReleaseFunc = nope("host-release-func");
export const hostReleaseMemory = nope("host-release-memory");
export const hostReleaseTable = nope("host-release-table");
export const hostReleaseGlobal = nope("host-release-global");
export const hostModuleImportsCount = nope("host-module-imports-count");
export const hostModuleExportsCount = nope("host-module-exports-count");
export const hostModuleImportAt = nope("host-module-import-at");
export const hostModuleExportAt = nope("host-module-export-at");

export const NODE_TRANSPORT_NOT_IMPLEMENTED_TAG = TAG;
