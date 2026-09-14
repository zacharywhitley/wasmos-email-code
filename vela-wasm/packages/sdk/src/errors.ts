// Host-side errors thrown by the browser bridge (as distinct from
// typed guest errors returned as values, e.g. `CommandResult::Rejected`
// or `ViewError`).

export class WasmOSError extends Error {
  override readonly cause?: unknown;

  constructor(message: string, options?: { cause?: unknown }) {
    super(message);
    this.name = "WasmOSError";
    if (options?.cause !== undefined) this.cause = options.cause;
  }
}
