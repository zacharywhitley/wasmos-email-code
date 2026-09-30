/**
 * D1-tail digest resolution: fetch every digest a manifest names
 * through an {@link ArtifactSource}, verify along the way (the
 * source is contractually obliged to verify), return the bytes.
 *
 * Symmetric with the Rust `wasmos-artifact-resolver` crate.
 *
 * Sequential in this scaffold — matches the Rust side's default
 * ordering guarantees. Concurrent resolution via `Promise.all`
 * would speed cold cache miss on the browser lane but is deferred
 * to when we have a benchmark that justifies it (JS Promise.all
 * still opens N concurrent fetches per digest, which is what a
 * browser CDN wants to see, so this is a real speedup — but
 * behavior-wise there is no correctness difference).
 */

import type { ArtifactSource } from "./artifact-source.js";
import { ShimError } from "./errors.js";

export type ResolvedArtifacts = ReadonlyMap<string, Uint8Array>;

/**
 * Fetch every digest through `source`. Returns a map keyed by
 * wire-form digest exactly as the manifest wrote it.
 *
 * @throws {@link ShimError} — tag depends on the source's failure.
 *   {@link ArtifactSource#fetch} already tags its failures onto
 *   the bootstrap.wit init-error taxonomy; this function re-throws
 *   with the digest that failed prepended to the message.
 */
export async function resolveDigests(
  digests: readonly string[],
  source: ArtifactSource,
): Promise<ResolvedArtifacts> {
  const out = new Map<string, Uint8Array>();
  for (const digest of digests) {
    try {
      const bytes = await source.fetch(digest);
      out.set(digest, bytes);
    } catch (err) {
      if (err instanceof ShimError) {
        // Rethrow with the digest prepended so operators trace it.
        throw new ShimError(
          err.tag,
          `resolving \`${digest}\`: ${err.message.replace(/^[a-z-]+: /, "")}`,
        );
      }
      throw err;
    }
  }
  return out;
}
