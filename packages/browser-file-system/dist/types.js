// Shared type shapes for the JS backends of browser:file-system.
// These mirror the WIT `record` and `variant` shapes in
// wit/deps/browser-file-system/file-system.wit.
export function ok(val) {
    return { tag: 'ok', val };
}
export function err(kind, message) {
    return { tag: 'err', val: { tag: kind, val: message } };
}
