// @wasmos/ssr — Node subprocess supervisor for the wasmos-ui-ssr
// render-cli binary. Per D-008 §4 option (d).
//
// Typical use:
//
//   import { createSsrRuntime } from "@wasmos/ssr";
//
//   const ssr = createSsrRuntime({
//     binaryPath: "/abs/path/to/wasmos-ui-ssr-render-cli",
//   });
//
//   app.get("/task-list", async (req, res) => {
//     const { html, resumeDescriptor } = await ssr.renderToString({
//       component: "/abs/path/to/task-list.component.wasm",
//       projection: "task-list",
//       instanceName: `session-${req.session.id}`,
//     });
//     res.send(`<!doctype html><html><body>
//       <div id="mount">${html}</div>
//       <script type="application/json" id="wasmos-resume">${JSON.stringify(resumeDescriptor)}</script>
//       <script type="module" src="/hydrate.mjs"></script>
//     </body></html>`);
//   });
//
// The subprocess is spawned lazily on the first request; the same
// process handles every subsequent request. If the subprocess exits
// unexpectedly, it respawns on the next render() call.

import { SsrSupervisor, type SupervisorOptions } from "./supervisor.js";

export type {
    RenderCliRequest,
    RenderCliResult,
    RenderCliOkResult,
    RenderCliErrResult,
    RenderCliChunkResult,
    RenderCliDescriptorResult,
    RenderCliStreamFrame,
    RenderToStreamResult,
    SupervisorOptions,
} from "./supervisor.js";
export { SsrSupervisor } from "./supervisor.js";
export { encodeFrame, FrameDecoder, MAX_FRAME_BYTES } from "./framing.js";
export type { ResumeDescriptor } from "@wasmos/protocol";

/// Convenience factory. Returns an SsrSupervisor pre-configured with
/// the given options; behaves like `new SsrSupervisor(opts)` but
/// makes the "one supervisor per Node process" pattern read the way
/// D-008 §4 describes it.
export function createSsrRuntime(opts: SupervisorOptions): SsrSupervisor {
    return new SsrSupervisor(opts);
}
