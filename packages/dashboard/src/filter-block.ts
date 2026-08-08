// @vela/dashboard — small helpers for rendering the filter chrome
// declared in a `CompiledDashboard`. Optional — a caller who wants a
// bespoke filter UI reads `handle.filterCell(name)` directly and
// wires their own controls; these helpers exist for the common
// "vanilla `<select>` per filter" case that most demos want.
//
// Every helper mounts INSIDE a caller-supplied container element,
// wires the DOM control to the runtime's filter cell (writing on
// `input` / `change`, reflecting the cell's current value on the
// element's `.value`), and returns an unsubscribe fn. Disposing the
// unsub tears the control down + drops the cell listener.

import type { CompiledFilter } from "@wasmos/visualization-ir";
import type { DashboardHandle } from "./types.js";

/**
 * Render one `<select>` per `CompiledFilter` from the manifest,
 * inside `container`. Each select is labelled by the filter's name
 * and populated with the filter's `options`. Writing the select
 * writes the underlying filter cell (via `handle.setFilter`);
 * `handle.setFilter` from any other caller writes back to the
 * select's `.value`.
 *
 * Returns a disposal fn — call it to remove every rendered control
 * and drop every cell listener.
 */
export function renderFilterSelects(
  container: HTMLElement,
  handle: DashboardHandle,
): () => void {
  const disposers: Array<() => void> = [];
  const created: HTMLElement[] = [];
  for (const filter of handle.compiled.filters) {
    const { root, dispose } = mountFilterSelect(filter, handle);
    container.appendChild(root);
    created.push(root);
    disposers.push(dispose);
  }
  return () => {
    for (const d of disposers) {
      try {
        d();
      } catch {
        // ignore — dispose is best-effort
      }
    }
    for (const el of created) {
      if (el.parentNode) el.parentNode.removeChild(el);
    }
  };
}

interface MountedFilterControl {
  root: HTMLElement;
  dispose(): void;
}

function mountFilterSelect(
  filter: CompiledFilter,
  handle: DashboardHandle,
): MountedFilterControl {
  const root = document.createElement("label");
  root.className = "vela-dashboard-filter";
  root.setAttribute("data-filter", filter.name);

  const captionText = document.createElement("span");
  captionText.className = "vela-dashboard-filter-name";
  captionText.textContent = filter.name;
  root.appendChild(captionText);

  const select = document.createElement("select");
  select.className = "vela-dashboard-filter-select";
  select.setAttribute("data-vela-filter", filter.name);
  for (const opt of filter.options) {
    const optionEl = document.createElement("option");
    optionEl.value = opt;
    optionEl.textContent = opt;
    select.appendChild(optionEl);
  }
  root.appendChild(select);

  const cell = handle.filterCell(filter.name);
  select.value = cell.get();

  const onChange = (): void => {
    handle.setFilter(filter.name, select.value);
  };
  select.addEventListener("change", onChange);
  select.addEventListener("input", onChange);

  const cellUnsub = cell.subscribe((next) => {
    if (select.value !== next) select.value = next;
  });

  return {
    root,
    dispose(): void {
      select.removeEventListener("change", onChange);
      select.removeEventListener("input", onChange);
      cellUnsub();
    },
  };
}
