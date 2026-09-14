// Re-export the WIT-derived type surface from @wasmos/protocol/notifications
// so downstream code depends on `@wasmos/notifications` for both the
// runtime AND the types, without a second @wasmos/protocol import.
//
// Every type here is a proper wire-type mirror of the WIT records in
// wit/deps/wasmos-notifications/notifications.wit. When a wasm-hosted
// provider lands (a componentised backend that satisfies the
// notifications-implementer world), the same types flow through both
// paths.

export type {
  ListOptions,
  Notification,
  NotificationError,
  NotificationId,
  PostRequest,
  PrincipalId,
  Severity,
  WasmosNotificationsNotifications,
} from "@wasmos/protocol/notifications";
