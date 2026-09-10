/**
 * Error taxonomy mirroring the WIT variant in
 * `wit/deps/wasmos-bootstrap/bootstrap.wit:71-100`. Every failure
 * the shim can surface maps to one of these tags so callers can
 * dispatch on class rather than string-matching messages.
 */
export type ShimErrorTag = "runtime-unavailable" | "bootstrap-feature-detection-failed" | "configuration-provider-not-found" | "configuration-load-failed" | "configuration-invalid" | "policy-denied" | "internal-error";
export declare class ShimError extends Error {
    readonly tag: ShimErrorTag;
    constructor(tag: ShimErrorTag, message: string);
}
