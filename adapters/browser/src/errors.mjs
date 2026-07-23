// @ts-nocheck — internal wasm-boundary code; public API shape is checked via generated/index.d.ts
export const HostError = Object.freeze({
    NOT_FOUND: -1,
    PERMISSION_DENIED: -2,
    INVALID_ARGUMENT: -3,
    IO: -4,
    INTERNAL: -5,
});

export class FsError extends Error {
    constructor(tag, detail) {
        super(`browser:filesystem: ${tag}${detail ? `: ${detail}` : ""}`);
        this.name = "FsError";
        this.tag = tag;
        this.detail = detail;
    }
}

export class IoError extends Error {
    constructor(tag, detail) {
        super(`browser:stdio: ${tag}${detail ? `: ${detail}` : ""}`);
        this.name = "IoError";
        this.tag = tag;
        this.detail = detail;
    }
}

export function fsErrorToHostError(e) {
    if (e instanceof FsError) {
        switch (e.tag) {
            case "not-found": return HostError.NOT_FOUND;
            case "permission-denied": return HostError.PERMISSION_DENIED;
            case "invalid-argument": return HostError.INVALID_ARGUMENT;
            case "io": return HostError.IO;
            case "other": return HostError.INTERNAL;
        }
    }
    return errFromException(e);
}

export function ioErrorToHostError(_e) {
    return HostError.IO;
}

export function errFromException(e) {
    if (e && typeof e === "object") {
        const code = e.code;
        if (code === "ENOENT") return HostError.NOT_FOUND;
        if (code === "EACCES" || code === "EPERM") return HostError.PERMISSION_DENIED;
        if (code === "EINVAL" || code === "EBADF") return HostError.INVALID_ARGUMENT;
        if (typeof code === "string" && code.startsWith("E")) return HostError.IO;
    }
    return HostError.INTERNAL;
}

export function bitsToOpenFlags(bits) {
    return {
        read:     (bits & 0b0001) !== 0,
        write:    (bits & 0b0010) !== 0,
        create:   (bits & 0b0100) !== 0,
        truncate: (bits & 0b1000) !== 0,
    };
}

export class ExitTrap extends Error {
    constructor(status) {
        super(`browser:process/exit.exit(${status})`);
        this.name = "ExitTrap";
        this.status = status >>> 0;
    }
}
