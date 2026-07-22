export const HostError = Object.freeze({
    NOT_FOUND: -1,
    PERMISSION_DENIED: -2,
    INVALID_ARGUMENT: -3,
    IO: -4,
    OTHER: -5,
});

export function errFromException(e) {
    if (e && typeof e === "object") {
        const code = e.code;
        if (code === "ENOENT") return HostError.NOT_FOUND;
        if (code === "EACCES" || code === "EPERM") return HostError.PERMISSION_DENIED;
        if (code === "EINVAL" || code === "EBADF") return HostError.INVALID_ARGUMENT;
        if (typeof code === "string" && code.startsWith("E")) return HostError.IO;
    }
    return HostError.OTHER;
}

export class ExitTrap extends Error {
    constructor(status) {
        super(`wasi:cli/exit.exit(${status})`);
        this.name = "ExitTrap";
        this.status = status >>> 0;
    }
}
