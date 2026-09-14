// @vela/dashboard — runtime that mounts a CompiledDashboard manifest.
//
// Public entry. Consumers usually only need `createDashboardHost` +
// the types; the auth-gate, filter-block, and router-sync subpaths
// exist for callers that need one specific piece.
//
// Subpath imports remain the tree-shaking-friendly form:
//
//   import { createDashboardHost } from "@vela/dashboard/host";
//   import { renderFilterSelects } from "@vela/dashboard/filter-block";
//   import { installRouterSync } from "@vela/dashboard/router-sync";
//   import { principalSatisfies } from "@vela/dashboard/auth-gate";

export { createDashboardHost } from "./host.js";
export {
  principalSatisfies,
  primaryRoleOf,
  VELA_ROLE_CLAIM_URI,
} from "./auth-gate.js";
export { renderFilterSelects } from "./filter-block.js";
export { installRouterSync } from "./router-sync.js";
export type { RouterSyncHandle, RouterSyncOptions } from "./router-sync.js";
export type {
  DashboardHandle,
  DashboardHost,
  DashboardHostOptions,
  DatasetProvider,
  PanelHandle,
} from "./types.js";
