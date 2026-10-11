// CMP loader — reads a .cognition ZIP archive, parses
// cognition.toml, exposes the archived composed wasm +
// per-artifact metadata. Companion to cognitionc's Rust
// side (crates/cognitionc/src/lib.rs).

import JSZip from 'jszip';
import { parse as parseToml } from 'smol-toml';

/**
 * Loaded CMP handle. `manifest` is the parsed cognition.toml
 * (JS object shape 1:1 with the Rust CmpManifest);
 * `composedWasm` is the composed/pipeline.wasm bytes;
 * `artifacts` is the manifest's [[artifact]] entries
 * indexed by name for O(1) lookup.
 */
export class Cmp {
    constructor(manifest, composedWasm, zip) {
        this.manifest = manifest;
        this.composedWasm = composedWasm;
        this._zip = zip;
        this.artifacts = Object.fromEntries(
            (manifest.artifact ?? []).map((a) => [a.name, a]),
        );
    }

    /**
     * Read a path-scheme artifact's bytes from inside the
     * archive. Throws when the artifact uses the xet scheme —
     * use loadArtifactBytes for a scheme-agnostic lookup.
     * @param {string} name
     * @returns {Promise<Uint8Array>}
     */
    async pathArtifactBytes(name) {
        const a = this.artifacts[name];
        if (!a) throw new Error(`Cmp: no artifact named ${JSON.stringify(name)}`);
        if (!a.path) {
            throw new Error(
                `Cmp: artifact ${JSON.stringify(name)} is xet-scheme; ` +
                    `use loadArtifactBytes(name, resolver) instead`,
            );
        }
        const file = this._zip.file(a.path);
        if (!file) {
            throw new Error(
                `Cmp: manifest declares artifact at ${a.path} but archive has no such entry`,
            );
        }
        return new Uint8Array(await file.async('uint8array'));
    }

    /**
     * Scheme-agnostic artifact fetch. Path-scheme artifacts
     * come out of the archive; xet-scheme artifacts route
     * through the supplied ArtifactResolver.
     * @param {string} name
     * @param {{ resolve(pointerOrHex: string): Promise<Uint8Array> }} resolver
     * @returns {Promise<Uint8Array>}
     */
    async loadArtifactBytes(name, resolver) {
        const a = this.artifacts[name];
        if (!a) throw new Error(`Cmp: no artifact named ${JSON.stringify(name)}`);
        if (a.path) return this.pathArtifactBytes(name);
        if (a.xet) {
            if (!resolver) {
                throw new Error(
                    `Cmp: artifact ${JSON.stringify(name)} is xet-scheme but no resolver was provided`,
                );
            }
            return resolver.resolve(a.xet);
        }
        throw new Error(`Cmp: artifact ${JSON.stringify(name)} has no location`);
    }

    /**
     * Iterate every [[capability]] entry the manifest
     * advertises.
     * @returns {Array<{interface: string, implementation: string}>}
     */
    capabilities() {
        return this.manifest.capability ?? [];
    }

    /**
     * True when this CMP advertises the given capability
     * TRI (matches on `interface` field exact-string).
     * @param {string} tri
     */
    hasCapability(tri) {
        return this.capabilities().some((c) => c.interface === tri);
    }
}

/**
 * Open a .cognition archive from a Uint8Array of ZIP bytes.
 * Parses cognition.toml + extracts composed/pipeline.wasm,
 * returns a Cmp handle.
 * @param {Uint8Array | ArrayBuffer} zipBytes
 * @returns {Promise<Cmp>}
 */
export async function openCmp(zipBytes) {
    const zip = await JSZip.loadAsync(zipBytes);

    const manifestFile = zip.file('cognition.toml');
    if (!manifestFile) {
        throw new Error(
            'openCmp: archive missing cognition.toml — not a valid CMP',
        );
    }
    const manifestText = await manifestFile.async('string');
    const manifest = parseToml(manifestText);

    // composed/pipeline.wasm — canonical location per CMP
    // format spec §Single-file archive. Absent for pure-
    // source CMPs (no [components] map) but the majority of
    // real workloads have it.
    let composedWasm = null;
    const composedFile = zip.file('composed/pipeline.wasm');
    if (composedFile) {
        composedWasm = new Uint8Array(await composedFile.async('uint8array'));
    }

    return new Cmp(manifest, composedWasm, zip);
}

/**
 * Convenience: open a CMP from a URL. Uses fetch().
 * @param {string} url
 * @param {typeof fetch} [fetchImpl]
 */
export async function openCmpFromUrl(url, fetchImpl = globalThis.fetch) {
    const resp = await fetchImpl(url);
    if (!resp.ok) {
        throw new Error(`openCmpFromUrl: HTTP ${resp.status} from ${url}`);
    }
    return openCmp(new Uint8Array(await resp.arrayBuffer()));
}
