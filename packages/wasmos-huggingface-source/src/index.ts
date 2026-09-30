// @tegmentum/wasmos-huggingface-source — path-based artifact source
// backed by the HuggingFace file API.
//
// Complements wasmos-deployment-boot's digest-keyed CacheStorageSource with a
// path-keyed alternative that resolves (repo, revision, path)
// tuples against HF's tree + resolve endpoints, extracts the
// LFS-declared sha256 for each file, and post-verifies fetched
// bytes through wasmos-deployment-boot's digest layer.
//
// # Two-step lookup
//
// HuggingFace exposes files under two URL shapes:
//
//   1. `https://huggingface.co/api/models/${repo}/tree/${rev}?recursive=true`
//      — the tree metadata JSON.  Each entry carries `oid` (git blob
//      SHA), size, path, and — for LFS-backed files — `lfs.oid`
//      (canonical sha256) + `lfs.size`.
//
//   2. `https://huggingface.co/${repo}/resolve/${rev}/${path}` — the
//      actual file bytes (LFS files auto-redirect to their storage).
//
// The tree gets cached per (repo, revision) so a caller that opens
// multiple artifacts from the same repo hits the API once.
//
// # Digest strategy
//
//   - LFS-backed files: use `lfs.oid` verbatim (canonical sha256).
//   - Non-LFS files (small config JSON, tokenizer.json, etc.): fetch
//     bytes + hash locally via `computeDigestHex('sha256', bytes)`
//     from wasmos-deployment-boot.  HF's `oid` is a git blob SHA (not
//     sha256-of-content) so we can't trust it as the manifest digest.
//
// # Not in this package
//
// This is only the FILE API layer.  The full Xet CAS reconstruction
// protocol (chunked content-addressed download with dedup) lives in
// the separate `xet-wasm` module and is out of scope here — that's
// a substantial Rust project.  Callers that want Xet dedup wire this
// package's `HuggingFaceSource` into their broader fetch orchestration.

import { computeDigestHex, verifyDigest, parseDigest } from "@tegmentum/wasmos-deployment-boot/digest";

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
export class HuggingFaceSource {
  readonly #baseUrl: string;
  readonly #fetch: typeof fetch;
  readonly #treeCache = new Map<string, Map<string, TreeEntry>>();

  constructor(opts: HuggingFaceSourceOptions = {}) {
    this.#baseUrl = (opts.baseUrl ?? "https://huggingface.co").replace(/\/+$/, "");
    this.#fetch = opts.fetch ?? globalThis.fetch.bind(globalThis);
  }

  /**
   * Fetch HuggingFace's tree listing for a repo+revision.  Returns
   * a Map keyed by file path.  Cached per (repo, revision).
   */
  async getTree(repo: string, revision = "main"): Promise<Map<string, TreeEntry>> {
    const key = `${repo}@${revision}`;
    const hit = this.#treeCache.get(key);
    if (hit) return hit;
    const url = `${this.#baseUrl}/api/models/${repo}/tree/${revision}?recursive=true`;
    const resp = await this.#fetch(url);
    if (!resp.ok) {
      throw new Error(`HF tree ${key} → ${resp.status} ${resp.statusText}`);
    }
    const entries = (await resp.json()) as TreeEntry[];
    const byPath = new Map<string, TreeEntry>();
    for (const entry of entries) {
      if (entry.type === "file") byPath.set(entry.path, entry);
    }
    this.#treeCache.set(key, byPath);
    return byPath;
  }

  /**
   * Build the file-resolve URL for `(repo, revision, path)`.  LFS
   * files auto-redirect to their storage backend when this URL is
   * fetched.
   */
  resolveUrl(repo: string, revision: string, path: string): string {
    return `${this.#baseUrl}/${repo}/resolve/${revision}/${path}`;
  }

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
  async getArtifactMeta(
    tree: Map<string, TreeEntry>,
    repo: string,
    revision: string,
    path: string,
  ): Promise<ArtifactMeta> {
    const entry = tree.get(path);
    if (!entry) {
      throw new Error(`HF tree missing file: ${path}`);
    }
    if (entry.lfs && entry.lfs.oid) {
      const oid = entry.lfs.oid.startsWith("sha256:")
        ? entry.lfs.oid.slice("sha256:".length)
        : entry.lfs.oid;
      return {
        sha256: oid,
        size: entry.lfs.size ?? entry.size ?? 0,
        prefetched: null,
      };
    }
    // Non-LFS: fetch + hash. HF small files rarely exceed a few MB.
    const url = this.resolveUrl(repo, revision, path);
    const resp = await this.#fetch(url);
    if (!resp.ok) throw new Error(`GET ${url} → ${resp.status}`);
    const bytes = new Uint8Array(await resp.arrayBuffer());
    const hex = await computeDigestHex("sha256", bytes);
    return { sha256: hex, size: bytes.length, prefetched: bytes };
  }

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
  async fetchAndVerify(
    repo: string,
    revision: string,
    path: string,
    expectedSha256Hex?: string,
  ): Promise<Uint8Array> {
    const url = this.resolveUrl(repo, revision, path);
    const resp = await this.#fetch(url);
    if (!resp.ok) {
      throw new Error(`GET ${url} → ${resp.status} ${resp.statusText}`);
    }
    const bytes = new Uint8Array(await resp.arrayBuffer());
    if (expectedSha256Hex) {
      const d = parseDigest(`sha256:${expectedSha256Hex}`);
      await verifyDigest(d, bytes);
    }
    return bytes;
  }
}

/** Convenience — build a source with default options. */
export function createHuggingFaceSource(
  opts: HuggingFaceSourceOptions = {},
): HuggingFaceSource {
  return new HuggingFaceSource(opts);
}
