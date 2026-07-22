package run.tegmentum.wasip2.endive;

import run.tegmentum.wasip2.endive.generated.HostPrimitivesInterface;

/**
 * Java equivalent of the {@code wasip2:host/primitives} WIT interface (see {@code
 * wit/host-primitives.wit}).
 *
 * <p>The authoritative signatures live in {@link HostPrimitivesInterface}, generated from the WIT
 * file by the {@code tools/host-primitives-codegen} crate — regenerate via {@code just codegen}.
 * This type exists as a thin extension so that existing callers can keep referring to {@code
 * HostPrimitives} (and to nested types like {@code HostPrimitives.FsStat}) without an import
 * change.
 *
 * <h2>Byte-level boundary</h2>
 *
 * <p>Strings and byte lists cross the boundary as {@code (length, read)} pairs. The Rust wrapper in
 * {@code wasi_p2_common::host_primitives} handles the two-call sequence; implementations of this
 * interface are only responsible for producing the right bytes.
 *
 * <h2>Errors</h2>
 *
 * <p>Fallible operations return {@code int}: non-negative on success (with the meaning documented
 * per method), negative on failure. The negative codes are the ones enumerated in {@link
 * HostErrorCode}.
 *
 * @see JvmHostPrimitives for the reference implementation against plain {@code java.io} / {@code
 *     java.nio} / {@code java.time} / {@code java.security}.
 */
public interface HostPrimitives extends HostPrimitivesInterface {
  // Every method and nested type comes from HostPrimitivesInterface.
  // Do not add hand-written members here — put them on the generated
  // interface (via the WIT source) or accept the drift alarm from
  // `just ci-check`.
}
