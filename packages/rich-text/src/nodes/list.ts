// Vela block registry — list.
//
// Reuses `@lexical/list`'s `ListNode` + `ListItemNode`. Vela exposes
// bullet + ordered + check variants. Editor wiring calls
// `registerList(editor)` in `src/editor.ts` so `INSERT_UNORDERED_LIST_COMMAND`
// / `INSERT_ORDERED_LIST_COMMAND` / `INSERT_CHECK_LIST_COMMAND` are
// live; the Markdown shortcut set binds `- ` / `* ` / `1. ` / `- [ ] `
// automatically.

export {
  $createListItemNode,
  $createListNode,
  $isListItemNode,
  $isListNode,
  ListItemNode,
  ListNode,
} from "@lexical/list";
export type {
  ListType,
  SerializedListItemNode,
  SerializedListNode,
} from "@lexical/list";
