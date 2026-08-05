// Set-property value coercion for the allow-listed DOM properties.
//
// The load-bearing case is numeric properties (`selectedIndex`,
// `scrollTop`, `tabIndex`, ...). Before the coercion fix, a guest
// emitting `PropertyValue::Integer(bigint)` for `.selectedIndex`
// would land a raw `bigint` on the DOM setter, which throws
// `TypeError: Cannot convert a BigInt value to a number` and poisons
// the patcher for the rest of its lifetime. The fix accepts wire-side
// integers on numeric properties, coerces them to `Number`, and
// refuses out-of-range values with a legible audit warning instead of
// letting them silently truncate.

import { describe, expect, it } from "vitest";
import type {
  PatcherAuditEvent,
  PatchSet,
  ViewSnapshot,
} from "@wasmos/protocol";
import { DomPatcher } from "./index.js";

/// A `<select>` seed with two `<option>` children so we can exercise
/// `.selectedIndex` against a real select-list.
function selectSnapshot(): ViewSnapshot {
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
            tag: "select",
            attributes: [],
            children: ["opt-a", "opt-b"],
          },
        },
        {
          tag: "element",
          val: {
            id: "opt-a",
            namespace: undefined,
            tag: "option",
            attributes: [{ name: "value", value: "a" }],
            children: [],
          },
        },
        {
          tag: "element",
          val: {
            id: "opt-b",
            namespace: undefined,
            tag: "option",
            attributes: [{ name: "value", value: "b" }],
            children: [],
          },
        },
      ],
    },
  };
}

/// A minimal `<div>` seed for scrollTop / regression tests that don't
/// need a form control.
function divSnapshot(): ViewSnapshot {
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
            children: [],
          },
        },
      ],
    },
  };
}

function setPropertyPatch(
  property: string,
  value: import("@wasmos/protocol").PropertyValue,
): PatchSet {
  return {
    view: "test-view",
    fromVersion: 0n,
    toVersion: 1n,
    operations: [
      {
        tag: "set-property",
        val: { node: "root-el", property, value },
      },
    ],
  };
}

describe("coercePropertyValue — numeric DOM properties", () => {
  it("coerces a wire-side integer to Number for selectedIndex on <select>", () => {
    const audits: PatcherAuditEvent[] = [];
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, selectSnapshot(), {
      onAudit: (e) => audits.push(e),
    });

    const patch = setPropertyPatch("selectedIndex", {
      tag: "integer",
      val: 1n,
    });
    const result = patcher.applyPatch(patch);
    expect(result.ok).toBe(true);
    patcher.flush();

    const select = host.firstElementChild as HTMLSelectElement;
    expect(select.tagName).toBe("SELECT");
    // The setter received a JS Number, not a BigInt — happy-dom
    // reflects the assignment onto `.selectedIndex`.
    expect(select.selectedIndex).toBe(1);

    // No warn+skip audit — the coercion succeeded cleanly.
    const warns = audits.filter((e) => e.kind === "warning");
    expect(warns).toEqual([]);
  });

  it("rejects an out-of-range bigint with a safe-integer warning", () => {
    const warnings: string[] = [];
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, selectSnapshot(), {
      onAudit: (e) => {
        if (e.kind === "warning") warnings.push(e.message);
      },
    });

    // 2^53 is one past MAX_SAFE_INTEGER — coercing it to Number would
    // silently round. The patcher must refuse.
    const overflowing = 1n << 53n;
    const patch = setPropertyPatch("selectedIndex", {
      tag: "integer",
      val: overflowing,
    });
    const result = patcher.applyPatch(patch);
    // The patch itself is well-formed — Phase A doesn't tank it — but
    // the offending op is skipped and audited.
    expect(result.ok).toBe(true);
    patcher.flush();

    const select = host.firstElementChild as HTMLSelectElement;
    // `.selectedIndex` untouched; still the default 0.
    expect(select.selectedIndex).toBe(0);

    expect(warnings.length).toBe(1);
    const msg = warnings[0] ?? "";
    expect(msg).toContain("selectedIndex");
    expect(msg).toContain("MAX_SAFE_INTEGER");
  });

  it("accepts integer 0 for scrollTop without warning", () => {
    const warnings: string[] = [];
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, divSnapshot(), {
      onAudit: (e) => {
        if (e.kind === "warning") warnings.push(e.message);
      },
    });

    const patch = setPropertyPatch("scrollTop", {
      tag: "integer",
      val: 0n,
    });
    const result = patcher.applyPatch(patch);
    expect(result.ok).toBe(true);
    patcher.flush();

    expect(warnings).toEqual([]);
    // happy-dom stores the assignment even though it doesn't lay out
    // scroll containers — we only need to confirm the setter didn't
    // throw and no warn+skip fired.
    const div = host.firstElementChild as HTMLElement;
    expect(div.scrollTop).toBe(0);
  });

  it("still rejects an unknown property via the allow-list path", () => {
    const warnings: string[] = [];
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, divSnapshot(), {
      onAudit: (e) => {
        if (e.kind === "warning") warnings.push(e.message);
      },
    });

    const patch = setPropertyPatch("innerHTML", {
      tag: "text",
      val: "<script>alert(1)</script>",
    });
    const result = patcher.applyPatch(patch);
    // Warn+skip semantics — the patch as a whole applies, but the
    // op is dropped before it can reach the DOM.
    expect(result.ok).toBe(true);
    patcher.flush();

    const div = host.firstElementChild as HTMLElement;
    // Confirm the setter was NOT called — no `<script>` snuck in.
    expect(div.children.length).toBe(0);
    expect(div.textContent).toBe("");

    expect(warnings.length).toBe(1);
    expect(warnings[0]).toContain("innerHTML");
    expect(warnings[0]).toContain("allow-list");
  });

  it("accepts boolean values on the boolean-typed allow-list entries", () => {
    // Adds a checkbox <input> and toggles `.checked` via a boolean
    // wire value — regression guard for the boolean path so we
    // don't lose coverage while extending the catalog.
    const host = document.createElement("div");
    const snap: ViewSnapshot = {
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
              tag: "input",
              attributes: [{ name: "type", value: "checkbox" }],
              children: [],
            },
          },
        ],
      },
    };
    const warnings: string[] = [];
    const patcher = DomPatcher.mount(host, snap, {
      onAudit: (e) => {
        if (e.kind === "warning") warnings.push(e.message);
      },
    });

    const patch = setPropertyPatch("checked", { tag: "boolean", val: true });
    expect(patcher.applyPatch(patch).ok).toBe(true);
    patcher.flush();

    const input = host.firstElementChild as HTMLInputElement;
    expect(input.checked).toBe(true);
    expect(warnings).toEqual([]);
  });

  it("rejects a mistyped wire value on a numeric property", () => {
    const warnings: string[] = [];
    const host = document.createElement("div");
    const patcher = DomPatcher.mount(host, selectSnapshot(), {
      onAudit: (e) => {
        if (e.kind === "warning") warnings.push(e.message);
      },
    });

    // A text value where a number is expected — the setter would
    // silently coerce to NaN or a stringified index; refuse instead.
    const patch = setPropertyPatch("selectedIndex", {
      tag: "text",
      val: "1",
    });
    expect(patcher.applyPatch(patch).ok).toBe(true);
    patcher.flush();

    const select = host.firstElementChild as HTMLSelectElement;
    expect(select.selectedIndex).toBe(0);
    expect(warnings.length).toBe(1);
    expect(warnings[0]).toContain("selectedIndex");
    expect(warnings[0]).toContain("numeric");
  });
});
