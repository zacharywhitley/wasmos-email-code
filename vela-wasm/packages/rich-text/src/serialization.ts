// @vela/rich-text — serialization helpers.
//
// Two exports:
//
//   - `renderEditorStateToHtml(state)` — walks a
//     `SerializedEditorState` JSON tree and emits an HTML string.
//     Structural render — every Vela block type has a defined shape.
//     Deterministic: given the same JSON, this always emits the
//     same HTML. Used by `VelaEditor.serializeToHtml()`.
//
//   - `stringifyEditorState(state)` — canonical JSON stringify with
//     stable field ordering + no whitespace. Callers persisting the
//     state (auto-save / dataset writes) want stable bytes so a byte
//     comparison detects real changes.
//
// Markdown export is handled directly by `@lexical/markdown`'s
// `$convertToMarkdownString` (called from `editor.ts`). It's
// approximate — Callout / Embed / Image blocks are lossy in
// Markdown; the plan-doc §Design constraints notes this caveat.

import type {
  SerializedEditorState,
  SerializedElementNode,
  SerializedLexicalNode,
  SerializedTextNode,
} from "lexical";
import type { SerializedHeadingNode } from "@lexical/rich-text";
import type {
  SerializedListItemNode,
  SerializedListNode,
} from "@lexical/list";
import type { SerializedNativeCodeNode, SerializedCodeBlockNode } from "./nodes/code.js";
import type { SerializedImageNode } from "./nodes/image.js";
import type { SerializedEmbedNode } from "./nodes/embed.js";
import type { SerializedCalloutNode } from "./nodes/callout.js";

const escapeHtml = (s: string): string =>
  s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");

const escapeAttr = (s: string): string => escapeHtml(s);

/**
 * Render a `SerializedEditorState` as an HTML string. Structural —
 * every recognized block type has a fixed HTML shape. Unrecognized
 * node types fall through to a `<div data-lexical-type="...">`
 * placeholder so a downstream chrome can pick them up.
 */
export function renderEditorStateToHtml(state: SerializedEditorState): string {
  return renderChildren(state.root.children ?? []);
}

/**
 * Canonical JSON representation. Field order is preserved as
 * Lexical emits (root at top, then children). No whitespace.
 */
export function stringifyEditorState(state: SerializedEditorState): string {
  return JSON.stringify(state);
}

// ---------------------------------------------------------------------------
// Node dispatch
// ---------------------------------------------------------------------------

function renderChildren(children: ReadonlyArray<SerializedLexicalNode>): string {
  return children.map(renderNode).join("");
}

function renderNode(node: SerializedLexicalNode): string {
  switch (node.type) {
    case "paragraph":
      return renderElement("p", node as SerializedElementNode);
    case "heading": {
      const h = node as SerializedHeadingNode;
      return renderElement(h.tag, h as unknown as SerializedElementNode);
    }
    case "quote":
      return renderElement("blockquote", node as SerializedElementNode);
    case "list": {
      const l = node as SerializedListNode;
      const tag =
        l.listType === "number" ? "ol" : l.listType === "check" ? "ul" : "ul";
      const cls = l.listType === "check" ? ' class="vela-rich-text-list-check"' : "";
      return `<${tag}${cls}>${renderChildren(l.children ?? [])}</${tag}>`;
    }
    case "listitem": {
      const li = node as SerializedListItemNode;
      const checked = li.checked === true ? ' data-checked="true"' : "";
      return `<li${checked}>${renderChildren(li.children ?? [])}</li>`;
    }
    case "text":
      return renderText(node as SerializedTextNode);
    case "linebreak":
      return "<br>";
    case "code":
      return renderNativeCode(node as SerializedNativeCodeNode);
    case "code-highlight":
      // Emitted inside a native `code` block; render as plain text
      // so the fenced text round-trips even without highlight tokens.
      return escapeHtml((node as SerializedTextNode).text ?? "");
    case "vela-code-block":
      return renderCodeBlock(node as SerializedCodeBlockNode);
    case "vela-image":
      return renderImage(node as SerializedImageNode);
    case "vela-embed":
      return renderEmbed(node as SerializedEmbedNode);
    case "vela-callout":
      return renderCallout(node as SerializedCalloutNode);
    case "vela-horizontal-rule":
      return `<hr data-vela-block="horizontal-rule">`;
    default:
      // Unknown block — emit a defensive placeholder rather than
      // dropping the content. Downstream chrome can pick it up via
      // the data attribute.
      return `<div data-lexical-type="${escapeAttr(node.type)}"></div>`;
  }
}

function renderElement(tag: string, node: SerializedElementNode): string {
  return `<${tag}>${renderChildren(node.children ?? [])}</${tag}>`;
}

function renderText(node: SerializedTextNode): string {
  const text = escapeHtml(node.text ?? "");
  const fmt = node.format ?? 0;
  let out = text;
  // Lexical's TEXT_TYPE_TO_FORMAT bitfield — the flag values are stable.
  //   1: bold, 2: italic, 4: strikethrough, 8: underline, 16: code,
  //   32: subscript, 64: superscript, 128: highlight
  if (fmt & 1) out = `<strong>${out}</strong>`;
  if (fmt & 2) out = `<em>${out}</em>`;
  if (fmt & 8) out = `<u>${out}</u>`;
  if (fmt & 4) out = `<s>${out}</s>`;
  if (fmt & 16) out = `<code>${out}</code>`;
  if (fmt & 32) out = `<sub>${out}</sub>`;
  if (fmt & 64) out = `<sup>${out}</sup>`;
  if (fmt & 128) out = `<mark>${out}</mark>`;
  return out;
}

function renderNativeCode(node: SerializedNativeCodeNode): string {
  const lang = node.language ? ` data-language="${escapeAttr(node.language)}"` : "";
  return `<pre${lang}><code>${renderChildren(node.children ?? [])}</code></pre>`;
}

function renderCodeBlock(node: SerializedCodeBlockNode): string {
  const lang = node.language
    ? ` data-language="${escapeAttr(node.language)}"`
    : "";
  return `<pre data-vela-block="code"${lang}><code>${escapeHtml(node.code)}</code></pre>`;
}

function renderImage(node: SerializedImageNode): string {
  const width = node.width ? ` width="${node.width}"` : "";
  const height = node.height ? ` height="${node.height}"` : "";
  const alt = node.alt ? ` alt="${escapeAttr(node.alt)}"` : "";
  return `<img data-vela-block="image" data-blob-key="${escapeAttr(node.blobKey)}"${alt}${width}${height}>`;
}

function renderEmbed(node: SerializedEmbedNode): string {
  const attrs = Object.entries(node.attributes ?? {})
    .filter(([, v]) => v !== undefined && v !== null)
    .map(([k, v]) => ` data-attr-${escapeAttr(k)}="${escapeAttr(String(v))}"`)
    .join("");
  return `<div data-vela-block="embed" data-embed-kind="${escapeAttr(node.kind)}"${attrs}></div>`;
}

function renderCallout(node: SerializedCalloutNode): string {
  const icon = node.icon
    ? `<span class="vela-callout-icon">${escapeHtml(node.icon)}</span>`
    : "";
  const body = renderChildren(node.children ?? []);
  return `<aside data-vela-block="callout" data-color-role="${escapeAttr(node.colorRole)}">${icon}${body}</aside>`;
}
