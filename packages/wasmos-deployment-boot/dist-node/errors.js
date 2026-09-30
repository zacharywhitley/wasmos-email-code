/**
 * Error taxonomy mirroring the WIT variant in
 * `wit/deps/wasmos-bootstrap/bootstrap.wit:71-100`. Every failure
 * the shim can surface maps to one of these tags so callers can
 * dispatch on class rather than string-matching messages.
 */
export class ShimError extends Error {
    tag;
    constructor(tag, message) {
        super(`${tag}: ${message}`);
        this.tag = tag;
        this.name = "ShimError";
    }
}
//# sourceMappingURL=errors.js.map