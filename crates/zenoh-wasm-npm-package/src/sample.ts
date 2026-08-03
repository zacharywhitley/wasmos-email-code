// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Sample — one Zenoh Sample as delivered to a subscriber. Mirrors the
// WIT `sample` record from wit/session.wit but with idiomatic TS
// naming (keyExpr not key-expr — the jco output already handles that
// transform).
//
// Payload shape: `Uint8Array`. The raw jco surface hands us a
// `Uint8Array` too, so the wrapper's job here is mostly to expose a
// public interface (the raw shape has a `private constructor` since
// the type comes out of a WIT record; consumers should be able to
// destructure it freely).

/**
 * Publisher-origin metadata attached to samples originating from a
 * remote publisher. Absent on samples the local session generated
 * itself (e.g. `session.put` echoing back to a local subscriber).
 */
export interface SourceInfo {
    /** The publisher's Zenoh ID as a hex string. */
    sourceId: string;
    /** Sequence number assigned by the publisher's session for causal ordering. */
    sourceSn: bigint;
}

/**
 * Milestone 45 — sample kind. Put samples carry a payload; Delete
 * samples signal absence of a value at the key.
 */
export type SampleKind = 'put' | 'delete';

/**
 * One Zenoh Sample as delivered to a subscriber. Mirrors the WIT
 * `sample` record.
 */
export interface Sample {
    /**
     * The concrete key expression this sample was published on. May
     * be a subset of the subscriber's `keyExpr` (subscribers take a
     * wildcard; samples arrive with the concrete key).
     */
    keyExpr: string;
    /**
     * Milestone 45 — sample kind. `'delete'` samples carry an empty
     * `payload` and signal absence; `'put'` samples carry the
     * published value.
     */
    kind: SampleKind;
    /**
     * The published payload as raw bytes. Interpretation is
     * application-defined; see `encoding` for the advertised MIME.
     * Empty for `kind: 'delete'` samples.
     */
    payload: Uint8Array;
    /**
     * Encoding advertised by the publisher (mime-ish string, e.g.
     * `"text/plain"`, `"application/json"`, `"application/octet-stream"`).
     * Empty string when no encoding was set.
     */
    encoding: string;
    /**
     * Sample timestamp as nanoseconds since the Unix epoch, or
     * `undefined` if the publisher did not attach one.
     */
    timestampNs?: bigint;
    /**
     * Publisher-origin metadata, or `undefined` for locally-generated
     * samples.
     */
    sourceInfo?: SourceInfo;
    /**
     * Milestone 46 — user-attachment bytes if the publisher attached
     * any, or `undefined`. Interpretation is application-defined.
     */
    attachment?: Uint8Array;
    /**
     * Milestone 66 — QoS express flag advertised by the publisher.
     * When true the sender bypassed the batcher for lower latency.
     */
    express?: boolean;
    /**
     * Milestone 66 — priority class the publisher used.
     */
    priority?: import('./raw.js').RawPriority;
    /**
     * Milestone 66 — congestion-control policy the publisher used.
     *
     * Milestone 76 — narrowed to a 2-value shape (`'block'` /
     * `'drop'`) via the WIT `received-congestion-control` enum.
     * BlockFirst is Drop-on-timeout at the wire — a
     * BlockFirst-timed-out sample never arrives at a subscriber,
     * and a BlockFirst-delivered sample is byte-identical to a
     * Drop-delivered one — so on the read side there is no
     * observable to distinguish them. Rather than surface a
     * variant a subscriber could never produce (the M66 shape did),
     * we collapse BlockFirst to `'drop'` in the WIT-conversion
     * layer. Callers that were string-comparing against
     * `'block-first'` here on the receive side were relying on
     * something structurally impossible; the check is a no-op in
     * practice and safe to remove.
     */
    congestionControl?: import('./raw.js').RawReceivedCongestionControl;
}

const utf8Decoder = new TextDecoder('utf-8');

/**
 * Decode a sample's payload as a UTF-8 string. Convenience for the
 * common "publisher put a text/plain payload" case; equivalent to
 * `new TextDecoder(encoding).decode(sample.payload)`.
 *
 * Throws if the payload is not valid UTF-8 (`{ fatal: true }`).
 */
export function payloadAsString(sample: Sample, encoding = 'utf-8'): string {
    if (encoding === 'utf-8') {
        return utf8Decoder.decode(sample.payload);
    }
    return new TextDecoder(encoding, { fatal: true }).decode(sample.payload);
}

/**
 * Decode a sample's payload as JSON. Convenience for the common
 * "publisher put an application/json payload" case; equivalent to
 * `JSON.parse(payloadAsString(sample))`. Uses UTF-8 by convention
 * (RFC 8259).
 */
export function payloadAsJSON<T = unknown>(sample: Sample): T {
    return JSON.parse(payloadAsString(sample, 'utf-8')) as T;
}
