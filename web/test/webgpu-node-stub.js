// Browser-only stub for the optional Node `webgpu` package. The fork
// dynamically imports it only when `navigator.gpu` is absent (Node
// context) — in Chrome that branch never fires, so a stub that
// throws is safe.
export function create() {
  throw new Error("browser bench: `webgpu` package unavailable in-browser");
}
export default { create };
