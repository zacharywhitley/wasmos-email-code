// world root:component/root
import type * as WasiCliEnvironment from './interfaces/wasi-cli-environment.js'; // wasi:cli/environment@0.2.6
import type * as WasiCliExit from './interfaces/wasi-cli-exit.js'; // wasi:cli/exit@0.2.6
import type * as WasiCliStderr from './interfaces/wasi-cli-stderr.js'; // wasi:cli/stderr@0.2.6
import type * as WasiCliStdin from './interfaces/wasi-cli-stdin.js'; // wasi:cli/stdin@0.2.6
import type * as WasiCliStdout from './interfaces/wasi-cli-stdout.js'; // wasi:cli/stdout@0.2.6
import type * as WasiCliTerminalInput from './interfaces/wasi-cli-terminal-input.js'; // wasi:cli/terminal-input@0.2.6
import type * as WasiCliTerminalOutput from './interfaces/wasi-cli-terminal-output.js'; // wasi:cli/terminal-output@0.2.6
import type * as WasiCliTerminalStderr from './interfaces/wasi-cli-terminal-stderr.js'; // wasi:cli/terminal-stderr@0.2.6
import type * as WasiCliTerminalStdin from './interfaces/wasi-cli-terminal-stdin.js'; // wasi:cli/terminal-stdin@0.2.6
import type * as WasiCliTerminalStdout from './interfaces/wasi-cli-terminal-stdout.js'; // wasi:cli/terminal-stdout@0.2.6
import type * as WasiClocksMonotonicClock from './interfaces/wasi-clocks-monotonic-clock.js'; // wasi:clocks/monotonic-clock@0.2.6
import type * as WasiClocksWallClock from './interfaces/wasi-clocks-wall-clock.js'; // wasi:clocks/wall-clock@0.2.6
import type * as WasiFilesystemPreopens from './interfaces/wasi-filesystem-preopens.js'; // wasi:filesystem/preopens@0.2.6
import type * as WasiFilesystemTypes from './interfaces/wasi-filesystem-types.js'; // wasi:filesystem/types@0.2.6
import type * as WasiIoError from './interfaces/wasi-io-error.js'; // wasi:io/error@0.2.6
import type * as WasiIoPoll from './interfaces/wasi-io-poll.js'; // wasi:io/poll@0.2.6
import type * as WasiIoStreams from './interfaces/wasi-io-streams.js'; // wasi:io/streams@0.2.6
import type * as WasiRandomInsecureSeed from './interfaces/wasi-random-insecure-seed.js'; // wasi:random/insecure-seed@0.2.6
import type * as WasiRandomInsecure from './interfaces/wasi-random-insecure.js'; // wasi:random/insecure@0.2.6
import type * as WasiRandomRandom from './interfaces/wasi-random-random.js'; // wasi:random/random@0.2.6
import type * as WasiSocketsInstanceNetwork from './interfaces/wasi-sockets-instance-network.js'; // wasi:sockets/instance-network@0.2.6
import type * as WasiSocketsIpNameLookup from './interfaces/wasi-sockets-ip-name-lookup.js'; // wasi:sockets/ip-name-lookup@0.2.6
import type * as WasiSocketsNetwork from './interfaces/wasi-sockets-network.js'; // wasi:sockets/network@0.2.6
import type * as WasiSocketsTcpCreateSocket from './interfaces/wasi-sockets-tcp-create-socket.js'; // wasi:sockets/tcp-create-socket@0.2.6
import type * as WasiSocketsTcp from './interfaces/wasi-sockets-tcp.js'; // wasi:sockets/tcp@0.2.6
import type * as WasiSocketsUdpCreateSocket from './interfaces/wasi-sockets-udp-create-socket.js'; // wasi:sockets/udp-create-socket@0.2.6
import type * as WasiSocketsUdp from './interfaces/wasi-sockets-udp.js'; // wasi:sockets/udp@0.2.6
import type * as PostgisWasmPostgisTypes from './interfaces/postgis-wasm-postgis-types.js'; // postgis:wasm/postgis-types@0.1.0
import type * as PostgisWasmPostgisConstructors from './interfaces/postgis-wasm-postgis-constructors.js'; // postgis:wasm/postgis-constructors@0.1.0
import type * as PostgisWasmPostgisMeasurements from './interfaces/postgis-wasm-postgis-measurements.js'; // postgis:wasm/postgis-measurements@0.1.0
import type * as PostgisWasmPostgisPredicates from './interfaces/postgis-wasm-postgis-predicates.js'; // postgis:wasm/postgis-predicates@0.1.0
import type * as PostgisWasmPostgisProcessing from './interfaces/postgis-wasm-postgis-processing.js'; // postgis:wasm/postgis-processing@0.1.0
import type * as PostgisWasmPostgisAccessors from './interfaces/postgis-wasm-postgis-accessors.js'; // postgis:wasm/postgis-accessors@0.1.0
import type * as PostgisWasmPostgisTransformations from './interfaces/postgis-wasm-postgis-transformations.js'; // postgis:wasm/postgis-transformations@0.1.0
import type * as PostgisWasmPostgisOutput from './interfaces/postgis-wasm-postgis-output.js'; // postgis:wasm/postgis-output@0.1.0
import type * as PostgisWasmPostgisGeodetic from './interfaces/postgis-wasm-postgis-geodetic.js'; // postgis:wasm/postgis-geodetic@0.1.0
import type * as PostgisWasmPostgisClustering from './interfaces/postgis-wasm-postgis-clustering.js'; // postgis:wasm/postgis-clustering@0.1.0
import type * as PostgisWasmPostgisLinearRef from './interfaces/postgis-wasm-postgis-linear-ref.js'; // postgis:wasm/postgis-linear-ref@0.1.0
import type * as PostgisWasmPostgisSpatialIndex from './interfaces/postgis-wasm-postgis-spatial-index.js'; // postgis:wasm/postgis-spatial-index@0.1.0
import type * as PostgisWasmPostgisBatch from './interfaces/postgis-wasm-postgis-batch.js'; // postgis:wasm/postgis-batch@0.1.0
import type * as PostgisWasmPostgisOperators from './interfaces/postgis-wasm-postgis-operators.js'; // postgis:wasm/postgis-operators@0.1.0
import type * as PostgisWasmPostgisAggregates from './interfaces/postgis-wasm-postgis-aggregates.js'; // postgis:wasm/postgis-aggregates@0.1.0
import type * as PostgisWasmPostgisThreeD from './interfaces/postgis-wasm-postgis-three-d.js'; // postgis:wasm/postgis-three-d@0.1.0
import type * as PostgisWasmPostgisRasterTypes from './interfaces/postgis-wasm-postgis-raster-types.js'; // postgis:wasm/postgis-raster-types@0.1.0
import type * as PostgisWasmPostgisRasterConstructors from './interfaces/postgis-wasm-postgis-raster-constructors.js'; // postgis:wasm/postgis-raster-constructors@0.1.0
import type * as PostgisWasmPostgisRasterAccessors from './interfaces/postgis-wasm-postgis-raster-accessors.js'; // postgis:wasm/postgis-raster-accessors@0.1.0
import type * as PostgisWasmPostgisRasterPixels from './interfaces/postgis-wasm-postgis-raster-pixels.js'; // postgis:wasm/postgis-raster-pixels@0.1.0
import type * as PostgisWasmPostgisRasterOutput from './interfaces/postgis-wasm-postgis-raster-output.js'; // postgis:wasm/postgis-raster-output@0.1.0
import type * as PostgisWasmPostgisRasterStats from './interfaces/postgis-wasm-postgis-raster-stats.js'; // postgis:wasm/postgis-raster-stats@0.1.0
import type * as PostgisWasmPostgisRasterMapalgebra from './interfaces/postgis-wasm-postgis-raster-mapalgebra.js'; // postgis:wasm/postgis-raster-mapalgebra@0.1.0
import type * as PostgisWasmPostgisRasterVector from './interfaces/postgis-wasm-postgis-raster-vector.js'; // postgis:wasm/postgis-raster-vector@0.1.0
import type * as PostgisWasmPostgisRasterPredicates from './interfaces/postgis-wasm-postgis-raster-predicates.js'; // postgis:wasm/postgis-raster-predicates@0.1.0
import type * as PostgisWasmPostgisRasterProcessing from './interfaces/postgis-wasm-postgis-raster-processing.js'; // postgis:wasm/postgis-raster-processing@0.1.0
import type * as PostgisWasmPostgisTopologyTypes from './interfaces/postgis-wasm-postgis-topology-types.js'; // postgis:wasm/postgis-topology-types@0.1.0
import type * as PostgisWasmPostgisTopologyEdit from './interfaces/postgis-wasm-postgis-topology-edit.js'; // postgis:wasm/postgis-topology-edit@0.1.0
import type * as PostgisWasmPostgisTopologyQuery from './interfaces/postgis-wasm-postgis-topology-query.js'; // postgis:wasm/postgis-topology-query@0.1.0
import type * as PostgisWasmPostgisTopologyOutput from './interfaces/postgis-wasm-postgis-topology-output.js'; // postgis:wasm/postgis-topology-output@0.1.0
import type * as PostgisWasmPostgisTopologyTopogeom from './interfaces/postgis-wasm-postgis-topology-topogeom.js'; // postgis:wasm/postgis-topology-topogeom@0.1.0
import type * as PostgisWasmPostgisSfcgal from './interfaces/postgis-wasm-postgis-sfcgal.js'; // postgis:wasm/postgis-sfcgal@0.1.0
import type * as PostgisWasmPostgisGeocoder from './interfaces/postgis-wasm-postgis-geocoder.js'; // postgis:wasm/postgis-geocoder@0.1.0
export interface ImportObject {
  'wasi:cli/environment@0.2.6': typeof WasiCliEnvironment,
  'wasi:cli/exit@0.2.6': typeof WasiCliExit,
  'wasi:cli/stderr@0.2.6': typeof WasiCliStderr,
  'wasi:cli/stdin@0.2.6': typeof WasiCliStdin,
  'wasi:cli/stdout@0.2.6': typeof WasiCliStdout,
  'wasi:cli/terminal-input@0.2.6': typeof WasiCliTerminalInput,
  'wasi:cli/terminal-output@0.2.6': typeof WasiCliTerminalOutput,
  'wasi:cli/terminal-stderr@0.2.6': typeof WasiCliTerminalStderr,
  'wasi:cli/terminal-stdin@0.2.6': typeof WasiCliTerminalStdin,
  'wasi:cli/terminal-stdout@0.2.6': typeof WasiCliTerminalStdout,
  'wasi:clocks/monotonic-clock@0.2.6': typeof WasiClocksMonotonicClock,
  'wasi:clocks/wall-clock@0.2.6': typeof WasiClocksWallClock,
  'wasi:filesystem/preopens@0.2.6': typeof WasiFilesystemPreopens,
  'wasi:filesystem/types@0.2.6': typeof WasiFilesystemTypes,
  'wasi:io/error@0.2.6': typeof WasiIoError,
  'wasi:io/poll@0.2.6': typeof WasiIoPoll,
  'wasi:io/streams@0.2.6': typeof WasiIoStreams,
  'wasi:random/insecure-seed@0.2.6': typeof WasiRandomInsecureSeed,
  'wasi:random/insecure@0.2.6': typeof WasiRandomInsecure,
  'wasi:random/random@0.2.6': typeof WasiRandomRandom,
  'wasi:sockets/instance-network@0.2.6': typeof WasiSocketsInstanceNetwork,
  'wasi:sockets/ip-name-lookup@0.2.6': typeof WasiSocketsIpNameLookup,
  'wasi:sockets/network@0.2.6': typeof WasiSocketsNetwork,
  'wasi:sockets/tcp-create-socket@0.2.6': typeof WasiSocketsTcpCreateSocket,
  'wasi:sockets/tcp@0.2.6': typeof WasiSocketsTcp,
  'wasi:sockets/udp-create-socket@0.2.6': typeof WasiSocketsUdpCreateSocket,
  'wasi:sockets/udp@0.2.6': typeof WasiSocketsUdp,
}
export interface Root {
  'postgis:wasm/postgis-types@0.1.0': typeof PostgisWasmPostgisTypes,
  postgisTypes: typeof PostgisWasmPostgisTypes,
  'postgis:wasm/postgis-constructors@0.1.0': typeof PostgisWasmPostgisConstructors,
  postgisConstructors: typeof PostgisWasmPostgisConstructors,
  'postgis:wasm/postgis-measurements@0.1.0': typeof PostgisWasmPostgisMeasurements,
  postgisMeasurements: typeof PostgisWasmPostgisMeasurements,
  'postgis:wasm/postgis-predicates@0.1.0': typeof PostgisWasmPostgisPredicates,
  postgisPredicates: typeof PostgisWasmPostgisPredicates,
  'postgis:wasm/postgis-processing@0.1.0': typeof PostgisWasmPostgisProcessing,
  postgisProcessing: typeof PostgisWasmPostgisProcessing,
  'postgis:wasm/postgis-accessors@0.1.0': typeof PostgisWasmPostgisAccessors,
  postgisAccessors: typeof PostgisWasmPostgisAccessors,
  'postgis:wasm/postgis-transformations@0.1.0': typeof PostgisWasmPostgisTransformations,
  postgisTransformations: typeof PostgisWasmPostgisTransformations,
  'postgis:wasm/postgis-output@0.1.0': typeof PostgisWasmPostgisOutput,
  postgisOutput: typeof PostgisWasmPostgisOutput,
  'postgis:wasm/postgis-geodetic@0.1.0': typeof PostgisWasmPostgisGeodetic,
  postgisGeodetic: typeof PostgisWasmPostgisGeodetic,
  'postgis:wasm/postgis-clustering@0.1.0': typeof PostgisWasmPostgisClustering,
  postgisClustering: typeof PostgisWasmPostgisClustering,
  'postgis:wasm/postgis-linear-ref@0.1.0': typeof PostgisWasmPostgisLinearRef,
  postgisLinearRef: typeof PostgisWasmPostgisLinearRef,
  'postgis:wasm/postgis-spatial-index@0.1.0': typeof PostgisWasmPostgisSpatialIndex,
  postgisSpatialIndex: typeof PostgisWasmPostgisSpatialIndex,
  'postgis:wasm/postgis-batch@0.1.0': typeof PostgisWasmPostgisBatch,
  postgisBatch: typeof PostgisWasmPostgisBatch,
  'postgis:wasm/postgis-operators@0.1.0': typeof PostgisWasmPostgisOperators,
  postgisOperators: typeof PostgisWasmPostgisOperators,
  'postgis:wasm/postgis-aggregates@0.1.0': typeof PostgisWasmPostgisAggregates,
  postgisAggregates: typeof PostgisWasmPostgisAggregates,
  'postgis:wasm/postgis-three-d@0.1.0': typeof PostgisWasmPostgisThreeD,
  postgisThreeD: typeof PostgisWasmPostgisThreeD,
  'postgis:wasm/postgis-raster-types@0.1.0': typeof PostgisWasmPostgisRasterTypes,
  postgisRasterTypes: typeof PostgisWasmPostgisRasterTypes,
  'postgis:wasm/postgis-raster-constructors@0.1.0': typeof PostgisWasmPostgisRasterConstructors,
  postgisRasterConstructors: typeof PostgisWasmPostgisRasterConstructors,
  'postgis:wasm/postgis-raster-accessors@0.1.0': typeof PostgisWasmPostgisRasterAccessors,
  postgisRasterAccessors: typeof PostgisWasmPostgisRasterAccessors,
  'postgis:wasm/postgis-raster-pixels@0.1.0': typeof PostgisWasmPostgisRasterPixels,
  postgisRasterPixels: typeof PostgisWasmPostgisRasterPixels,
  'postgis:wasm/postgis-raster-output@0.1.0': typeof PostgisWasmPostgisRasterOutput,
  postgisRasterOutput: typeof PostgisWasmPostgisRasterOutput,
  'postgis:wasm/postgis-raster-stats@0.1.0': typeof PostgisWasmPostgisRasterStats,
  postgisRasterStats: typeof PostgisWasmPostgisRasterStats,
  'postgis:wasm/postgis-raster-mapalgebra@0.1.0': typeof PostgisWasmPostgisRasterMapalgebra,
  postgisRasterMapalgebra: typeof PostgisWasmPostgisRasterMapalgebra,
  'postgis:wasm/postgis-raster-vector@0.1.0': typeof PostgisWasmPostgisRasterVector,
  postgisRasterVector: typeof PostgisWasmPostgisRasterVector,
  'postgis:wasm/postgis-raster-predicates@0.1.0': typeof PostgisWasmPostgisRasterPredicates,
  postgisRasterPredicates: typeof PostgisWasmPostgisRasterPredicates,
  'postgis:wasm/postgis-raster-processing@0.1.0': typeof PostgisWasmPostgisRasterProcessing,
  postgisRasterProcessing: typeof PostgisWasmPostgisRasterProcessing,
  'postgis:wasm/postgis-topology-types@0.1.0': typeof PostgisWasmPostgisTopologyTypes,
  postgisTopologyTypes: typeof PostgisWasmPostgisTopologyTypes,
  'postgis:wasm/postgis-topology-edit@0.1.0': typeof PostgisWasmPostgisTopologyEdit,
  postgisTopologyEdit: typeof PostgisWasmPostgisTopologyEdit,
  'postgis:wasm/postgis-topology-query@0.1.0': typeof PostgisWasmPostgisTopologyQuery,
  postgisTopologyQuery: typeof PostgisWasmPostgisTopologyQuery,
  'postgis:wasm/postgis-topology-output@0.1.0': typeof PostgisWasmPostgisTopologyOutput,
  postgisTopologyOutput: typeof PostgisWasmPostgisTopologyOutput,
  'postgis:wasm/postgis-topology-topogeom@0.1.0': typeof PostgisWasmPostgisTopologyTopogeom,
  postgisTopologyTopogeom: typeof PostgisWasmPostgisTopologyTopogeom,
  'postgis:wasm/postgis-sfcgal@0.1.0': typeof PostgisWasmPostgisSfcgal,
  postgisSfcgal: typeof PostgisWasmPostgisSfcgal,
  'postgis:wasm/postgis-geocoder@0.1.0': typeof PostgisWasmPostgisGeocoder,
  postgisGeocoder: typeof PostgisWasmPostgisGeocoder,
}

/**
* Instantiates this component with the provided imports and
* returns a map of all the exports of the component.
*
* This function is intended to be similar to the
* `WebAssembly.Instantiate` constructor. The second `imports`
* argument is the "import object" for wasm, except here it
* uses component-model-layer types instead of core wasm
* integers/numbers/etc.
*
* The first argument to this function, `getCoreModule`, is
* used to compile core wasm modules within the component.
* Components are composed of core wasm modules and this callback
* will be invoked per core wasm module. The caller of this
* function is responsible for reading the core wasm module
* identified by `path` and returning its compiled
* `WebAssembly.Module` object. This would use the
* `WebAssembly.Module` constructor on the web, for example.
*/
export function instantiate(
getCoreModule: (path: string) => WebAssembly.Module,
imports: ImportObject,
instantiateCore?: (module: WebAssembly.Module, imports: Record<string, any>) => WebAssembly.Instance
): Root;
export function instantiate(
getCoreModule: (path: string) => WebAssembly.Module | Promise<WebAssembly.Module>,
imports: ImportObject,
instantiateCore?: (module: WebAssembly.Module, imports: Record<string, any>) => WebAssembly.Instance | Promise<WebAssembly.Instance>
): Root | Promise<Root>;

