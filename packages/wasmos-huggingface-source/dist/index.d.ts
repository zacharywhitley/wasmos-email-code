export interface TreeEntry {
    readonly path: string;
    readonly type: "file" | "directory";
    readonly size?: number;
    readonly oid?: string;
    readonly lfs?: {
        readonly oid: string;
        readonly size: number;
    };
}
/**
 * Resolved metadata for one artifact — sha256 (canonical), size, and
 * optionally the prefetched bytes when the fetch happened during
 * metadata resolution (small non-LFS files hashed locally already
 * hold their bytes).
 */
export interface ArtifactMeta {
    readonly sha256: string;
    readonly size: number;
    readonly prefetched: Uint8Array | null;
}
export interface HuggingFaceSourceOptions {
    /**
     * Base URL for HuggingFace (default `"https://huggingface.co"`).
     * Override for a private mirror.  No trailing slash.
     */
    readonly baseUrl?: string;
    /**
     * Custom `fetch` — defaults to `globalThis.fetch`.  Injectable
     * for tests + for hosts that need auth headers.
     */
    readonly fetch?: typeof fetch;
}
/**
 * Path-based artifact source backed by HuggingFace's file API.
 *
 * # Usage
 *
 * ```ts
 * const source = new HuggingFaceSource();
 * const tree = await source.getTree("Xenova/gpt2", "main");
 * const meta = await source.getArtifactMeta(tree, "tokenizer.json");
 * const bytes = await source.fetchAndVerify(
 *   "Xenova/gpt2", "main", "tokenizer.json", meta.sha256,
 * );
 * ```
 */
export declare class HuggingFaceSource {
    #private;
    constructor(opts?: HuggingFaceSourceOptions);
    /**
     * Fetch HuggingFace's tree listing for a repo+revision.  Returns
     * a Map keyed by file path.  Cached per (repo, revision).
     */
    getTree(repo: string, revision?: string): Promise<Map<string, TreeEntry>>;
    /**
     * Build the file-resolve URL for `(repo, revision, path)`.  LFS
     * files auto-redirect to their storage backend when this URL is
     * fetched.
     */
    resolveUrl(repo: string, revision: string, path: string): string;
    /**
     * Resolve sha256+size for one artifact from HF tree metadata.
     *
     * LFS files: use `lfs.oid` verbatim (canonical sha256).  Non-LFS
     * files: fetch + hash locally via wasmos-deployment-boot's
     * `computeDigestHex('sha256', bytes)`.  HF's plain `oid` is a git
     * blob SHA (not sha256-of-content) so it can't be used as the
     * manifest digest.
     *
     * When a local fetch happens, the bytes are stashed on the
     * returned entry as `prefetched` so the caller can skip the
     * second network round-trip.
     */
    getArtifactMeta(tree: Map<string, TreeEntry>, repo: string, revision: string, path: string): Promise<ArtifactMeta>;
    /**
     * Fetch `(repo, revision, path)` and post-verify the bytes match
     * `expectedSha256Hex`.  Throws {@link Error} on HTTP failure and
     * {@link import("@tegmentum/wasmos-deployment-boot").ShimError} on digest
     * mismatch (routed through wasmos-deployment-boot's `verifyDigest`).
     *
     * Skip-verify when `expectedSha256Hex` is falsy — callers that
     * have no canonical digest (early metadata bootstrap) can still
     * fetch bytes without triggering a spurious rejection.
     */
    fetchAndVerify(repo: string, revision: string, path: string, expectedSha256Hex?: string): Promise<Uint8Array>;
}
/** Convenience — build a source with default options. */
export declare function createHuggingFaceSource(opts?: HuggingFaceSourceOptions): HuggingFaceSource;
