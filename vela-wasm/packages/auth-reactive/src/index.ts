// @vela/auth-reactive — barrel.
//
// Framework-neutral bridge between `@wasmos/auth`'s subscribe
// surface and `@vela/reactive`'s `ReadonlyCell<T>` primitive. Read
// each subpath's file header for the module-level design notes;
// this barrel only re-exports.
//
// Subpath imports remain the tree-shaking-friendly form for a page
// that only needs one bridge:
//
//   import { principalCell } from "@vela/auth-reactive/principal-cell";
//   import { claimCell }     from "@vela/auth-reactive/claim-cell";
//   import { roleCell }      from "@vela/auth-reactive/role-cell";

export { principalCell } from "./principal-cell.js";
export type {
  AuthRuntime,
  PrincipalCellHandle,
} from "./principal-cell.js";

export { claimCell } from "./claim-cell.js";
export type { ClaimCellHandle } from "./claim-cell.js";

export { roleCell, VELA_ROLE_CLAIM_URI } from "./role-cell.js";
export type { RoleCellHandle } from "./role-cell.js";
