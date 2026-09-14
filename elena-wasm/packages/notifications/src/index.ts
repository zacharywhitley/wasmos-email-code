// @wasmos/notifications — JS runtime for the wasmos:notifications
// WIT interface (`wasmos:notifications@0.1.0/notifications`).
//
// Barrel re-exports the public surface. The types re-export lives
// alongside the runtime so a caller can `import { Notifications,
// createInMemoryNotifications, Notification } from
// "@wasmos/notifications"` without a second `@wasmos/protocol/notifications`
// import.
//
// The optional reactive adapter lives at the `./reactive-adapter`
// subpath (so a caller who doesn't want `@vela/reactive` in their
// bundle graph never pays for the import).

export {
  createInMemoryNotifications,
  DEFAULT_CHANNEL_NAME,
  DEFAULT_LIST_LIMIT,
  MAX_BODY_BYTES,
  MAX_LIST_LIMIT,
  MAX_TITLE_BYTES,
  toError,
  __pairedChannelsForTests,
} from "./notifications.js";
export type {
  BroadcastChannelLike,
  InMemoryNotificationsOptions,
  Notifications,
  Subscription,
} from "./notifications.js";
export type {
  ListOptions,
  Notification,
  NotificationError,
  NotificationId,
  PostRequest,
  PrincipalId,
  Severity,
  WasmosNotificationsNotifications,
} from "./types.js";
