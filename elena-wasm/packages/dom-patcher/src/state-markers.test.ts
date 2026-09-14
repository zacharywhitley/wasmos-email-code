// Consumer-provided state markers survive across `replace-node`.
//
// The mount root is never the target of a subtree op (build-time
// invariants + patch schema make it a mounted-in-place host, not a
// cached descendant), so once a consumer-registered marker is
// toggled on it should stay on across arbitrary internal replace
// churn.

import { describe, expect, it } from "vitest";
import type {
  PatcherAuditEvent,
  PatchSet,
  ViewSnapshot,
} from "@wasmos/protocol";
import { DomPatcher } from "./index.js";

/// Minimal single-<div> snapshot with one cached child node.
function seedSnapshot(): ViewSnapshot {
  return {
    view: "test-view",
    version: 0n,
    tree: {
      root: "root-el",
      nodes: [
        {
          tag: "element",
          val: {
            id: "root-el",
            namespace: undefined,
            tag: "div",
            attributes: [],
            children: ["child-el"],
          },
        },
        {
          tag: "element",
          val: {
            id: "child-el",
            namespace: undefined,
            tag: "span",
            attributes: [],
            children: [],
          },
        },
      ],
    },
  };
}

describe("MountOptions.additionalStateMarkers", () => {
  it("permits a consumer-registered marker and preserves it across replace-node", () => {
    const audits: PatcherAuditEvent[] = [];
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, seedSnapshot(), {
      onAudit: (e) => audits.push(e),
      additionalStateMarkers: ["data-htmx-swapping"],
    });

    // Op 1: toggle the consumer marker on.
    // Op 2: replace an internal cached node. The marker lives on the
    //       mount root, not on the replaced node, so it must survive.
    const patch: PatchSet = {
      view: "test-view",
      fromVersion: 0n,
      toVersion: 1n,
      operations: [
        {
          tag: "set-state-marker",
          val: { marker: "data-htmx-swapping", present: true },
        },
        {
          tag: "replace-node",
          val: {
            old: "child-el",
            replace: {
              root: "child-el-v2",
              nodes: [
                {
                  tag: "element",
                  val: {
                    id: "child-el-v2",
                    namespace: undefined,
                    tag: "span",
                    attributes: [{ name: "class", value: "fresh" }],
                    children: [],
                  },
                },
              ],
            },
          },
        },
      ],
    };

    const result = patcher.applyPatch(patch);
    expect(result.ok).toBe(true);

    // Drain the batched frame synchronously so we can assert against
    // committed DOM state, not queued state.
    patcher.flush();

    expect(host.hasAttribute("data-htmx-swapping")).toBe(true);
    // Sanity: replace-node fired — the snapshot's <div id=root-el>
    // now wraps the replacement <span class="fresh">.
    const rootEl = host.firstElementChild;
    expect(rootEl?.tagName).toBe("DIV");
    const replaced = rootEl?.firstElementChild;
    expect(replaced?.tagName).toBe("SPAN");
    expect(replaced?.getAttribute("class")).toBe("fresh");

    // No warn+skip audit for the consumer marker — it must be treated
    // as first-class, not silently dropped.
    const warns = audits.filter((e) => e.kind === "warning");
    expect(warns).toEqual([]);
  });

  it("still warn+skips markers that are NOT in the merged allow-list", () => {
    const warnings: string[] = [];
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, seedSnapshot(), {
      onAudit: (e) => {
        if (e.kind === "warning") warnings.push(e.message);
      },
      additionalStateMarkers: ["data-htmx-swapping"],
    });

    const patch: PatchSet = {
      view: "test-view",
      fromVersion: 0n,
      toVersion: 1n,
      operations: [
        {
          tag: "set-state-marker",
          val: { marker: "data-not-registered", present: true },
        },
      ],
    };

    expect(patcher.applyPatch(patch).ok).toBe(true);
    patcher.flush();

    expect(host.hasAttribute("data-not-registered")).toBe(false);
    expect(warnings.some((m) => m.includes("data-not-registered"))).toBe(true);
  });

  it("keeps built-in markers working when additionalStateMarkers is omitted", () => {
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, seedSnapshot());
    const patch: PatchSet = {
      view: "test-view",
      fromVersion: 0n,
      toVersion: 1n,
      operations: [
        {
          tag: "set-state-marker",
          val: { marker: "wasmos-connected", present: true },
        },
      ],
    };
    expect(patcher.applyPatch(patch).ok).toBe(true);
    patcher.flush();
    expect(host.hasAttribute("wasmos-connected")).toBe(true);
  });
});
